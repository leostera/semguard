//! TypeScript and JavaScript facts (RFD0024): cached per file in [`FileCache`] (in
//! server memory and on disk), brought up to date by extracting only changed files and
//! files whose imports moved, and evaluated in memory alongside every other language.
//!
//! Per-file syntax rules run during extraction and cache their answers beside each file's
//! big facts; syntax facts themselves are dropped immediately and never stored on disk.

mod focus;
mod stored;

use std::path::Path;
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use semguard_cache::{Digest, FileCache, Inputs, Observation, Stat};
use semguard_graph::{FactSet, FactValue};
use semguard_lang_rust::FileStats;
use semguard_lang_ts::{CoreGroups, Dep, Extraction, Imports, MethodCallSite, Walk};

use crate::evaluate::EvalError;
use crate::files::{self, Answer, Checked, FileChecks};
use stored::{KeptAnswers, KeptSource, KeptStamp, StoredFacts, TsState};

/// Key under which a worktree's TypeScript state is kept in [`FileCache`].
const STATE: &str = "ts-state-v3";

/// Bounded parallel batch size so large monorepos don't hold every file's source text or
/// temporary `FactSet` in RAM at once.
const CHUNK_SIZE: usize = 256;

/// Paths from the project root that `files.exclude` excludes.
pub type Excluded<'a> = &'a (dyn Fn(&str) -> bool + Sync);

/// The project's TypeScript facts (big facts only), method call sites, file stats, and
/// per-file rule answers.
pub struct Extracted {
    pub facts: FactSet,
    pub method_calls: Vec<MethodCallSite>,
    pub files: FileStats,
    pub checked: Checked,
}

/// Every TypeScript fact of the tree at `root` needed by `wanted_project` (or all
/// non-syntax facts when `None`), extracted from scratch in bounded parallel chunks,
/// with each file checked by `checks`.
///
/// # Errors
/// If a rule can't be evaluated.
#[expect(clippy::implicit_hasher)]
pub fn in_memory(
    root: &Path,
    walk: &Walk,
    checks: &FileChecks<'_>,
    wanted_project: Option<&FxHashSet<String>>,
    inputs: &Inputs,
) -> Result<Extracted, EvalError> {
    let imports = Imports::new(root);
    let extraction = checks.extraction();
    let core = match wanted_project {
        None => CoreGroups::all(),
        Some(wanted) => {
            let relations = wanted.iter().map(String::as_str).chain(
                checks
                    .rules()
                    .iter()
                    .flat_map(|rule| rule.relations.iter().map(String::as_str)),
            );
            CoreGroups::for_relations(relations, extraction.syntax.groups())
        }
    };
    let mut computed = 0;
    let mut facts = FactSet::new();
    let mut method_calls = Vec::new();
    let mut checked = Checked::default();
    let mut intern: FxHashMap<Arc<str>, Arc<str>> = FxHashMap::default();
    let want_calls = wanted_project.is_none_or(|w| w.contains(crate::types::TS_RELATION));
    for chunk in walk.sources.chunks(CHUNK_SIZE) {
        let extracted: Vec<Done> = chunk
            .par_iter()
            .filter_map(|path| {
                let text = inputs.read_to_string(&root.join(path)).ok()?;
                Some(extract_checked_with(
                    &imports,
                    extraction,
                    core,
                    checks,
                    wanted_project,
                    path,
                    &text,
                ))
            })
            .collect();
        computed += extracted.len();
        for file in extracted {
            let ExtractedChecked {
                facts: file_facts,
                method_calls: file_calls,
                found,
            } = file?;
            extend_interned(&mut facts, file_facts, &mut intern);
            if want_calls {
                method_calls.extend(file_calls);
            }
            checked.add(checks, found);
        }
    }
    checked.took = checks.took();
    let want_dirs = wanted_project.is_none_or(|wanted| {
        ["symbol", "parent", "within", "defined_at"]
            .iter()
            .any(|relation| wanted.contains(*relation))
    });
    let want_cycles =
        wanted_project.is_none_or(|wanted| wanted.contains("scc") || wanted.contains("scc_member"));
    if want_cycles {
        let deps = deps_of(facts.get("dep"));
        let mut cyc = semguard_lang_ts::cycles(deps);
        if let Some(wanted) = wanted_project {
            cyc.retain(|relation| wanted.contains(relation));
        }
        extend_interned(&mut facts, cyc, &mut intern);
    }
    if want_dirs {
        let mut dirs = semguard_lang_ts::directories(walk.sources.iter().map(String::as_str));
        if let Some(wanted) = wanted_project {
            dirs.retain(|relation| wanted.contains(relation));
        }
        extend_interned(&mut facts, dirs, &mut intern);
    }
    Ok(Extracted {
        facts,
        method_calls,
        files: FileStats {
            by_stat: 0,
            by_content: 0,
            computed,
        },
        checked,
    })
}

/// What `checks` find in every TypeScript file of the tree at `root`, extracted in
/// bounded parallel chunks: each file's facts are dropped once it's checked.
///
/// # Errors
/// If a rule can't be evaluated.
pub fn check_files(
    root: &Path,
    walk: &Walk,
    checks: &FileChecks<'_>,
    inputs: &Inputs,
) -> Result<Checked, EvalError> {
    let imports = Imports::new(root);
    let extraction = checks.extraction();
    let core = checks.core_groups();
    let empty = FxHashSet::default();
    let mut checked = Checked::default();
    for chunk in walk.sources.chunks(CHUNK_SIZE) {
        let found: Vec<Result<Vec<Vec<Answer>>, EvalError>> = chunk
            .par_iter()
            .filter_map(|path| {
                let text = inputs.read_to_string(&root.join(path)).ok()?;
                let res = extract_checked_with(
                    &imports,
                    extraction,
                    core,
                    checks,
                    Some(&empty),
                    path,
                    &text,
                );
                Some(res.map(|extracted| extracted.found))
            })
            .collect();
        for found in found {
            checked.add(checks, found?);
        }
    }
    checked.took = checks.took();
    Ok(checked)
}

/// Brings the cached TypeScript state up to date with `root` using `cache`, returning the
/// assembled big facts, file stats, and per-file rule answers.
///
/// # Errors
/// If a per-file rule fails to evaluate.
#[expect(clippy::implicit_hasher)]
pub fn sync(
    cache: &FileCache,
    root: &Path,
    walk: &Walk,
    checks: &FileChecks<'_>,
    wanted_project: Option<&FxHashSet<String>>,
    inputs: &Inputs,
) -> Result<Extracted, EvalError> {
    let prev: Arc<TsState> = cache.kept(STATE).unwrap_or_default();
    let mut plan = look_all(root, walk, &prev, inputs);
    let imports = Imports::new(root);
    if !prev.sources.is_empty() && plan.moves_imports(&prev) {
        let moved = moved_imports(&prev, &imports, &plan);
        let reread: Vec<Changed> = moved
            .par_iter()
            .filter_map(|path| match look_entry(root, path, None, inputs) {
                Seen::Changed(changed) => Some(changed),
                _ => None,
            })
            .collect();
        plan.extract_again(reread);
    }
    if !checks.is_empty() {
        plan.find_unchecked(root, &prev, checks, inputs);
    }
    let next = apply_plan(&prev, root, walk, &plan, &imports, checks, inputs)?;
    if next.dirty {
        cache.keep(STATE, next.state.clone());
    }
    Ok(assemble(&next.state, walk, &plan, checks, wanted_project))
}

struct ExtractedChecked {
    facts: FactSet,
    method_calls: Vec<MethodCallSite>,
    found: Vec<Vec<Answer>>,
}

type Done = Result<ExtractedChecked, EvalError>;

fn extract_checked_with(
    imports: &Imports,
    extraction: Extraction,
    core: CoreGroups,
    checks: &FileChecks<'_>,
    wanted_project: Option<&FxHashSet<String>>,
    path: &str,
    text: &str,
) -> Done {
    let semguard_lang_ts::ExtractedFile {
        mut facts,
        method_calls,
    } = semguard_lang_ts::extract_file_with(imports, extraction, core, path, text);
    let found = if checks.is_empty() {
        Vec::new()
    } else {
        let mut indexed = checks.check_indexed(&facts)?;
        focus::locate(&facts, path, text, checks.rules(), &mut indexed);
        indexed
            .into_iter()
            .map(|answers| answers.into_iter().map(|(_, answer)| answer).collect())
            .collect()
    };
    checks.report_file(&found);
    match wanted_project {
        Some(wanted) => facts.retain(|relation| wanted.contains(relation)),
        None => facts.retain(|relation| !semguard_lang_ts::is_syntax(relation)),
    }
    Ok(ExtractedChecked {
        facts,
        method_calls,
        found,
    })
}

fn extend_interned(
    target: &mut FactSet,
    other: FactSet,
    intern: &mut FxHashMap<Arc<str>, Arc<str>>,
) {
    for (relation, tuples) in other.into_relations() {
        for mut tuple in tuples {
            for value in &mut tuple {
                if let FactValue::Str(text) = value {
                    if let Some(existing) = intern.get(text) {
                        *text = Arc::clone(existing);
                    } else {
                        intern.insert(Arc::clone(text), Arc::clone(text));
                    }
                }
            }
            target.insert(relation, tuple);
        }
    }
}

struct Changed {
    path: String,
    stamp: KeptStamp,
}

struct Touched {
    path: String,
    observation: Observation,
}

enum Seen {
    Unchanged,
    Touched { observation: Observation },
    Changed(Changed),
    Gone,
}

#[derive(Default)]
struct Plan {
    files: FileStats,
    changed: Vec<Changed>,
    unchecked: Vec<Changed>,
    touched: Vec<Touched>,
    removed_sources: Vec<String>,
    config_changed: bool,
    next_configs: FxHashMap<String, KeptStamp>,
}

impl Plan {
    fn moves_imports(&self, prev: &TsState) -> bool {
        let added = self
            .changed
            .iter()
            .any(|file| !prev.sources.contains_key(&file.path));
        added || !self.removed_sources.is_empty() || self.config_changed
    }

    fn extract_again(&mut self, moved: Vec<Changed>) {
        let start = self.changed.len();
        self.changed.extend(moved);
        let again: FxHashSet<&str> = self.changed[start..]
            .iter()
            .map(|changed| changed.path.as_str())
            .collect();
        let before = self.touched.len();
        self.touched
            .retain(|entry| !again.contains(entry.path.as_str()));
        let were_touched = before - self.touched.len();
        self.files.by_content -= were_touched;
        self.files.by_stat -= again.len() - were_touched;
        self.files.computed += again.len();
    }

    fn find_unchecked(
        &mut self,
        root: &Path,
        prev: &TsState,
        checks: &FileChecks<'_>,
        inputs: &Inputs,
    ) {
        let extracting: FxHashSet<&str> = self.changed.iter().map(|c| c.path.as_str()).collect();
        let removed: FxHashSet<&str> = self.removed_sources.iter().map(String::as_str).collect();
        let set_ok = prev.sets_covering(checks.keys());
        let lacking: Vec<&str> = prev
            .sources
            .iter()
            .filter(|(path, entry)| {
                !extracting.contains(path.as_str())
                    && !removed.contains(path.as_str())
                    && !set_ok
                        .get(entry.checked_set as usize)
                        .copied()
                        .unwrap_or(false)
            })
            .map(|(path, _)| path.as_str())
            .collect();
        if lacking.is_empty() {
            return;
        }
        let seen: Vec<Seen> = lacking
            .par_iter()
            .map(|path| look_entry(root, path, None, inputs))
            .collect();
        let mut changed = Vec::new();
        for seen in seen {
            let Seen::Changed(file) = seen else { continue };
            match prev.sources.get(&file.path) {
                Some(known) if known.stamp.digest == file.stamp.digest => self.unchecked.push(file),
                _ => changed.push(file),
            }
        }
        if !changed.is_empty() {
            self.extract_again(changed);
        }
    }
}

struct NextState {
    state: TsState,
    dirty: bool,
}

struct DerivedFacts {
    directories: StoredFacts,
    cycles: StoredFacts,
}

struct AppliedSources {
    rule_keys: Vec<String>,
    rule_sets: Vec<Vec<u32>>,
    sources: FxHashMap<String, Arc<KeptSource>>,
    structure_moved: bool,
    edges_moved: bool,
}

fn apply_sources(
    prev: &TsState,
    root: &Path,
    walk: &Walk,
    plan: &Plan,
    imports: &Imports,
    checks: &FileChecks<'_>,
    inputs: &Inputs,
) -> Result<AppliedSources, EvalError> {
    let extraction = checks.extraction();
    let mut rule_keys = prev.rule_keys.clone();
    let mut rule_sets = prev.rule_sets.clone();
    let (checked_set, key_ids) =
        TsState::intern_rule_set(&mut rule_keys, &mut rule_sets, checks.keys());
    let mut sources = prev.sources.clone();
    let mut structure_moved = prev.sources.is_empty() && !walk.sources.is_empty();
    let mut edges_moved = structure_moved;
    for removed in &plan.removed_sources {
        if sources.remove(removed).is_some() {
            structure_moved = true;
            edges_moved = true;
        }
    }
    for touched in &plan.touched {
        if let Some(existing) = sources.get(&touched.path) {
            sources.insert(
                touched.path.clone(),
                Arc::new(existing.with_observation(touched.observation)),
            );
        }
    }
    for chunk in plan.changed.chunks(CHUNK_SIZE) {
        let done: Vec<Result<Option<(KeptSource, bool)>, EvalError>> = chunk
            .par_iter()
            .map(|file| {
                let Ok(text) = inputs.read_to_string(&root.join(&file.path)) else {
                    return Ok(None);
                };
                let ExtractedChecked {
                    facts,
                    method_calls,
                    found,
                } = extract_checked_with(
                    imports,
                    extraction,
                    CoreGroups::all(),
                    checks,
                    None,
                    &file.path,
                    &text,
                )?;
                let edge_changed = deps_differ(prev.sources.get(&file.path), &facts);
                let encoded = StoredFacts::encode(&facts);
                let kept = KeptSource {
                    stamp: file.stamp,
                    facts: encoded,
                    method_calls,
                    checked_set,
                    answers: encode_answers(&key_ids, &found),
                };
                Ok(Some((kept, edge_changed)))
            })
            .collect();
        for (file, result) in chunk.iter().zip(done) {
            let Some((kept, edge_changed)) = result? else {
                continue;
            };
            structure_moved |= !prev.sources.contains_key(&file.path);
            edges_moved |= edge_changed;
            sources.insert(file.path.clone(), Arc::new(kept));
        }
    }
    let unchecked_core = checks.core_groups();
    let empty = FxHashSet::default();
    for chunk in plan.unchecked.chunks(CHUNK_SIZE) {
        let done: Vec<Result<Option<Vec<KeptAnswers>>, EvalError>> = chunk
            .par_iter()
            .map(|file| {
                let Ok(text) = inputs.read_to_string(&root.join(&file.path)) else {
                    return Ok(None);
                };
                let ExtractedChecked { found, .. } = extract_checked_with(
                    imports,
                    extraction,
                    unchecked_core,
                    checks,
                    Some(&empty),
                    &file.path,
                    &text,
                )?;
                Ok(Some(encode_answers(&key_ids, &found)))
            })
            .collect();
        for (file, result) in chunk.iter().zip(done) {
            let Some(answers) = result? else { continue };
            if let Some(existing) = sources.get(&file.path) {
                let updated = existing.with_checked(checked_set, answers);
                sources.insert(file.path.clone(), Arc::new(updated));
            }
        }
    }
    Ok(AppliedSources {
        rule_keys,
        rule_sets,
        sources,
        structure_moved,
        edges_moved,
    })
}

fn derive_project_facts(prev: &TsState, walk: &Walk, applied: &AppliedSources) -> DerivedFacts {
    let directories = if applied.structure_moved {
        let dir_facts = semguard_lang_ts::directories(walk.sources.iter().map(String::as_str));
        StoredFacts::encode(&dir_facts)
    } else {
        prev.directories.clone()
    };
    let cycles = if applied.edges_moved {
        let mut all_deps = Vec::new();
        for path in &walk.sources {
            if let Some(source) = applied.sources.get(path) {
                all_deps.extend(deps_of(&source.facts.decode_relation("dep")));
            }
        }
        let cyc_facts = semguard_lang_ts::cycles(all_deps);
        StoredFacts::encode(&cyc_facts)
    } else {
        prev.cycles.clone()
    };
    DerivedFacts {
        directories,
        cycles,
    }
}

fn apply_plan(
    prev: &TsState,
    root: &Path,
    walk: &Walk,
    plan: &Plan,
    imports: &Imports,
    checks: &FileChecks<'_>,
    inputs: &Inputs,
) -> Result<NextState, EvalError> {
    let applied = apply_sources(prev, root, walk, plan, imports, checks, inputs)?;
    let derived = derive_project_facts(prev, walk, &applied);
    let dirty = !plan.changed.is_empty()
        || !plan.unchecked.is_empty()
        || !plan.touched.is_empty()
        || !plan.removed_sources.is_empty()
        || plan.config_changed
        || applied.structure_moved
        || applied.edges_moved;
    Ok(NextState {
        state: TsState {
            rule_keys: applied.rule_keys,
            rule_sets: applied.rule_sets,
            sources: applied.sources,
            configs: plan.next_configs.clone(),
            directories: derived.directories,
            cycles: derived.cycles,
        },
        dirty,
    })
}

fn assemble(
    state: &TsState,
    walk: &Walk,
    plan: &Plan,
    checks: &FileChecks<'_>,
    wanted_project: Option<&FxHashSet<String>>,
) -> Extracted {
    struct DecodedChunk {
        facts: FactSet,
        method_calls: Vec<MethodCallSite>,
        found: Vec<(String, Answer)>,
    }

    // Fresh answers were reported as files were extracted. Only replay kept answers.
    let reported: FxHashSet<&str> = if checks.is_streaming() {
        plan.changed
            .iter()
            .chain(&plan.unchecked)
            .map(|file| file.path.as_str())
            .collect()
    } else {
        FxHashSet::default()
    };
    let active_rules: FxHashMap<u32, &crate::rules::Rule> = state
        .rule_keys
        .iter()
        .enumerate()
        .filter_map(|(idx, key)| {
            let id = u32::try_from(idx).ok()?;
            let rule = checks.rule_of(key)?;
            Some((id, rule))
        })
        .collect();
    let streaming = checks.is_streaming();
    let want_calls = wanted_project.is_none_or(|w| w.contains(crate::types::TS_RELATION));
    let chunks: Vec<DecodedChunk> = walk
        .sources
        .par_chunks(CHUNK_SIZE)
        .map(|chunk| {
            let mut local_facts = FactSet::new();
            let mut local_calls = Vec::new();
            let mut local_found = Vec::new();
            let mut intern: FxHashMap<Arc<str>, Arc<str>> = FxHashMap::default();
            for path in chunk {
                let Some(source) = state.sources.get(path) else {
                    continue;
                };
                source
                    .facts
                    .decode_wanted_into(&mut local_facts, wanted_project, &mut intern);
                if want_calls {
                    local_calls.extend(source.method_calls.iter().cloned());
                }
                for kept in &source.answers {
                    if kept.bytes.is_empty() {
                        continue;
                    }
                    let Some(&rule) = active_rules.get(&kept.key_id) else {
                        continue;
                    };
                    if let Some(answers) = files::decode(&kept.bytes) {
                        if streaming && !reported.contains(path.as_str()) {
                            checks.report_rule(rule, &answers);
                        }
                        local_found.extend(
                            answers
                                .into_iter()
                                .map(|answer| (rule.name.clone(), answer)),
                        );
                    }
                }
            }
            DecodedChunk {
                facts: local_facts,
                method_calls: local_calls,
                found: local_found,
            }
        })
        .collect();
    let mut facts = FactSet::new();
    let mut method_calls = Vec::new();
    let mut checked = Checked::default();
    for chunk in chunks {
        facts.extend(chunk.facts);
        method_calls.extend(chunk.method_calls);
        checked.found.extend(chunk.found);
    }
    let mut intern: FxHashMap<Arc<str>, Arc<str>> = FxHashMap::default();
    state
        .directories
        .decode_wanted_into(&mut facts, wanted_project, &mut intern);
    state
        .cycles
        .decode_wanted_into(&mut facts, wanted_project, &mut intern);
    checked.took = checks.took();
    Extracted {
        facts,
        method_calls,
        files: plan.files,
        checked,
    }
}

fn encode_answers(key_ids: &[u32], found: &[Vec<Answer>]) -> Vec<KeptAnswers> {
    key_ids
        .iter()
        .zip(found)
        .filter_map(|(&key_id, answers)| {
            let bytes = files::encode(answers);
            (!bytes.is_empty()).then_some(KeptAnswers { key_id, bytes })
        })
        .collect()
}

fn deps_differ(previous: Option<&Arc<KeptSource>>, now: &FactSet) -> bool {
    let Some(previous) = previous else {
        return !now.get("dep").is_empty();
    };
    let mut before = previous.facts.decode_relation("dep");
    let mut after = now.get("dep").to_vec();
    before.sort_unstable();
    after.sort_unstable();
    before != after
}

fn look_all(root: &Path, walk: &Walk, prev: &TsState, inputs: &Inputs) -> Plan {
    let mut plan = Plan::default();
    let seen_sources: Vec<Seen> = walk
        .sources
        .par_iter()
        .map(|path| look_entry(root, path, prev.sources.get(path).map(|s| s.stamp), inputs))
        .collect();
    for (path, seen) in walk.sources.iter().zip(seen_sources) {
        match seen {
            Seen::Unchanged => plan.files.by_stat += 1,
            Seen::Touched { observation } => {
                plan.files.by_content += 1;
                plan.touched.push(Touched {
                    path: path.clone(),
                    observation,
                });
            }
            Seen::Changed(changed) => {
                plan.files.computed += 1;
                plan.changed.push(changed);
            }
            Seen::Gone => {}
        }
    }
    let present_sources: FxHashSet<&str> = walk.sources.iter().map(String::as_str).collect();
    plan.removed_sources = prev
        .sources
        .keys()
        .filter(|path| !present_sources.contains(path.as_str()))
        .cloned()
        .collect();

    let seen_configs: Vec<Seen> = walk
        .configs
        .par_iter()
        .map(|path| look_entry(root, path, prev.configs.get(path).copied(), inputs))
        .collect();
    for (path, seen) in walk.configs.iter().zip(seen_configs) {
        match seen {
            Seen::Unchanged => {
                if let Some(&kept) = prev.configs.get(path) {
                    plan.next_configs.insert(path.clone(), kept);
                }
            }
            Seen::Touched { observation } => {
                if let Some(&kept) = prev.configs.get(path) {
                    plan.next_configs.insert(
                        path.clone(),
                        KeptStamp {
                            observation,
                            digest: kept.digest,
                        },
                    );
                }
            }
            Seen::Changed(changed) => {
                plan.config_changed = true;
                plan.next_configs.insert(path.clone(), changed.stamp);
            }
            Seen::Gone => {}
        }
    }
    if prev
        .configs
        .keys()
        .any(|path| !plan.next_configs.contains_key(path))
    {
        plan.config_changed = true;
    }
    plan
}

fn look_entry(root: &Path, path: &str, known: Option<KeptStamp>, inputs: &Inputs) -> Seen {
    let full = root.join(path);
    let Some(stat) = Stat::of_path(&full) else {
        inputs.kind(&full);
        return Seen::Gone;
    };
    if let Some(kept) = known
        && kept.observation.holds_for(&stat)
    {
        inputs.saw_read(&full, stat, kept.digest);
        return Seen::Unchanged;
    }
    let Ok(text) = inputs.read_to_string(&full) else {
        return Seen::Gone;
    };
    let digest = Digest::of_bytes(text.as_bytes());
    let observation = Observation::new(stat, inputs.started());
    match known {
        Some(kept) if kept.digest == digest => Seen::Touched { observation },
        _ => Seen::Changed(Changed {
            path: path.to_owned(),
            stamp: KeptStamp {
                observation,
                digest,
            },
        }),
    }
}

/// Unchanged sources one of whose imports now resolves somewhere else.
fn moved_imports(prev: &TsState, imports: &Imports, plan: &Plan) -> Vec<String> {
    let skip: FxHashSet<&str> = plan
        .changed
        .iter()
        .map(|changed| changed.path.as_str())
        .chain(plan.removed_sources.iter().map(String::as_str))
        .collect();
    let mut moved: Vec<String> = prev
        .sources
        .par_iter()
        .filter(|(path, _)| !skip.contains(path.as_str()))
        .filter_map(|(path, source)| {
            let changed = source
                .facts
                .decode_relation("ts:resolved")
                .iter()
                .any(|row| {
                    let [
                        FactValue::Str(file),
                        FactValue::Str(spec),
                        FactValue::Str(target),
                    ] = row.as_slice()
                    else {
                        return false;
                    };
                    imports.resolve(file, spec).id() != target.as_ref()
                });
            changed.then(|| path.clone())
        })
        .collect();
    moved.sort_unstable();
    moved
}

fn deps_of(rows: &[Vec<FactValue>]) -> Vec<Dep> {
    rows.iter()
        .filter_map(|row| match row.as_slice() {
            [
                FactValue::Str(parent),
                FactValue::Str(from),
                FactValue::Str(to),
            ] => Some(Dep {
                parent: parent.to_string(),
                from: from.to_string(),
                to: to.to_string(),
            }),
            _ => None,
        })
        .collect()
}
