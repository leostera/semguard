//! Compact serializable representation of a TypeScript worktree's cached state: big facts
//! per file (with a per-file string table), kept per-file rule answers, directories, and
//! cycles.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use semguard_cache::{Digest, Observation};
use semguard_graph::{FactSet, FactValue};
use serde::{Deserialize, Serialize};

/// Persisted TypeScript state for one worktree: big facts per file plus kept per-file
/// rule answers, directories, and cycles.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct TsState {
    pub(super) sources: FxHashMap<String, Arc<KeptSource>>,
    pub(super) configs: FxHashMap<String, KeptStamp>,
    pub(super) directories: StoredFacts,
    pub(super) cycles: StoredFacts,
}

/// Stat observation and content digest of a cached file.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) struct KeptStamp {
    pub(super) observation: Observation,
    pub(super) digest: Digest,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct KeptSource {
    pub(super) stamp: KeptStamp,
    pub(super) facts: StoredFacts,
    pub(super) checked: Vec<KeptAnswers>,
}

impl KeptSource {
    pub(super) fn has_all(&self, keys: &[String]) -> bool {
        let have: FxHashSet<&str> = self
            .checked
            .iter()
            .map(|entry| entry.key.as_str())
            .collect();
        keys.iter().all(|key| have.contains(key.as_str()))
    }

    pub(super) fn with_observation(&self, observation: Observation) -> Self {
        Self {
            stamp: KeptStamp {
                observation,
                digest: self.stamp.digest,
            },
            facts: self.facts.clone(),
            checked: self.checked.clone(),
        }
    }

    pub(super) fn with_checked(&self, checked: Vec<KeptAnswers>) -> Self {
        Self {
            stamp: self.stamp,
            facts: self.facts.clone(),
            checked,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct KeptAnswers {
    pub(super) key: String,
    pub(super) bytes: Vec<u8>,
}

/// Facts of one source file or derived table, interned by string index.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct StoredFacts {
    strings: Vec<String>,
    relations: Vec<StoredRelation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredRelation {
    name: String,
    rows: Vec<Vec<StoredValue>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum StoredValue {
    Str(u32),
    Int(i64),
}

impl StoredFacts {
    /// Encodes `facts` with a per-set string table.
    pub(super) fn encode(facts: &FactSet) -> Self {
        let mut strings: Vec<String> = Vec::new();
        let mut index: FxHashMap<&str, u32> = FxHashMap::default();
        let mut relations = Vec::new();
        for (name, tuples) in facts.relations() {
            if tuples.is_empty() {
                continue;
            }
            let rows = tuples
                .iter()
                .map(|tuple| encode_row(tuple, &mut strings, &mut index))
                .collect();
            relations.push(StoredRelation {
                name: (*name).to_owned(),
                rows,
            });
        }
        Self { strings, relations }
    }

    /// Decodes only relations matching `wanted` (or all if `None`) directly into `target`,
    /// interning strings across files via `intern`.
    pub(super) fn decode_wanted_into(
        &self,
        target: &mut FactSet,
        wanted: Option<&FxHashSet<String>>,
        intern: &mut FxHashMap<Arc<str>, Arc<str>>,
    ) {
        let mut needed_relations = Vec::new();
        for relation in &self.relations {
            if let Some(wanted) = wanted
                && !wanted.contains(relation.name.as_str())
            {
                continue;
            }
            if let Some(name) = static_relation(&relation.name) {
                needed_relations.push((name, &relation.rows));
            }
        }
        if needed_relations.is_empty() {
            return;
        }
        let strings: Vec<Arc<str>> = self
            .strings
            .iter()
            .map(|s| {
                if let Some(existing) = intern.get(s.as_str()) {
                    Arc::clone(existing)
                } else {
                    let arc: Arc<str> = Arc::from(s.as_str());
                    intern.insert(Arc::clone(&arc), Arc::clone(&arc));
                    arc
                }
            })
            .collect();
        for (name, rows) in needed_relations {
            for row in rows {
                target.insert(name, decode_row(row, &strings));
            }
        }
    }

    /// Decodes a single named relation's rows without decoding the rest of the file.
    pub(super) fn decode_relation(&self, relation_name: &str) -> Vec<Vec<FactValue>> {
        let Some(relation) = self.relations.iter().find(|r| r.name == relation_name) else {
            return Vec::new();
        };
        let strings: Vec<Arc<str>> = self.strings.iter().map(|s| Arc::from(s.as_str())).collect();
        relation
            .rows
            .iter()
            .map(|row| decode_row(row, &strings))
            .collect()
    }
}

fn encode_row<'a>(
    tuple: &'a [FactValue],
    strings: &mut Vec<String>,
    index: &mut FxHashMap<&'a str, u32>,
) -> Vec<StoredValue> {
    tuple
        .iter()
        .map(|value| match value {
            FactValue::Str(text) => {
                let id = *index.entry(text.as_ref()).or_insert_with(|| {
                    let id = u32::try_from(strings.len()).unwrap_or(u32::MAX);
                    strings.push(text.to_string());
                    id
                });
                StoredValue::Str(id)
            }
            FactValue::Int(number) => StoredValue::Int(*number),
        })
        .collect()
}

fn decode_row(row: &[StoredValue], strings: &[Arc<str>]) -> Vec<FactValue> {
    row.iter()
        .map(|value| match *value {
            StoredValue::Str(id) => strings
                .get(id as usize)
                .map_or_else(|| FactValue::from(""), |s| FactValue::Str(Arc::clone(s))),
            StoredValue::Int(number) => FactValue::Int(number),
        })
        .collect()
}

/// Maps a persisted relation name back to its static catalog string.
fn static_relation(name: &str) -> Option<&'static str> {
    semguard_graph::CORE_RELATIONS
        .iter()
        .chain(semguard_lang_ts::RELATIONS.iter())
        .find(|relation| relation.name == name)
        .map(|relation| relation.name)
}
