//! Sound static prerequisite analysis for Datalog rules.
//!
//! For each rule, computes a conservative necessary condition over a file's base store:
//! - `must_predicates`: `(predicate, arity)` relations that MUST have >= 1 row in any
//!   derivation of any query answer (checked via O(1) `FactStore::estimate` with all-`None`
//!   patterns, which never decodes `NumberedFacts`).
//! - `must_str_hashes`: 64-bit [`semguard_lang::ast::str_hash`] hashes of string constants
//!   that MUST exist in the base store's emitted strings in any derivation.
//! - `any_of_str_hashes`: disjunctions of string-fact tables joined directly against a
//!   base-sourced variable (e.g. `c_call_name(Call, Name, Line), c_mem_fn(Name)`), where
//!   at least one string in each disjunction MUST exist in the base store's emitted strings.
//!
//! Soundness: every condition is computed as a greatest fixed point over the rule and
//! library programs (intersecting across defining clauses and across rule queries, ignoring
//! negated atoms and builtins), so a rule is ONLY skipped when it is mathematically
//! guaranteed to produce zero answers.

use std::collections::BTreeSet;

use datafox::{Atom, Clause, HeadTerm, Query, Rule as DfRule, Term, Value};
use rustc_hash::{FxHashMap, FxHashSet};
use semguard_lang::ast::str_hash;

use crate::rules::{Library, Rule};

/// Necessary conditions for a [`Rule`] to produce at least one answer.
#[derive(Debug, Clone, Default)]
pub(crate) struct RulePrereq {
    /// Store/library `(predicate, arity)` pairs that must each have at least one row.
    pub(crate) must_predicates: Vec<(String, usize)>,
    /// 64-bit hashes of base-store strings that must all be present in the file.
    pub(crate) must_str_hashes: Vec<u64>,
    /// Disjunctions of 64-bit base-store string hashes: at least one hash in each inner
    /// slice must be present in the file.
    pub(crate) any_of_str_hashes: Vec<Vec<u64>>,
}

impl RulePrereq {
    /// Computes sound prerequisites for `rule` evaluated over `library`.
    #[must_use]
    pub(crate) fn for_rule(rule: &Rule, library: &Library) -> Self {
        if rule.queries.is_empty() {
            return Self::default();
        }
        let ctx = ProgramView::new(rule, library);
        let base_cols = ctx.compute_base_sourced_columns();
        let pred_reqs = ctx.compute_pred_reqs(&base_cols);

        // Intersect requirements across all queries of the rule: if ANY query can fire,
        // the rule must run.
        let mut combined: Option<ReqSet> = None;
        for query in &rule.queries {
            let single;
            let clauses: &[Clause] = match query {
                Query::Single(atom) => {
                    single = [Clause::Atom(atom.clone())];
                    &single
                }
                Query::Multi(clauses) => clauses.as_slice(),
            };
            let req = ctx.body_req(clauses, &pred_reqs, &base_cols);
            combined = Some(match combined {
                None => req,
                Some(acc) => acc.intersect(&req),
            });
        }
        let Some(ReqSet::Some(req)) = combined else {
            return Self::default();
        };

        let mut must_predicates: Vec<(String, usize)> = req.predicates.into_iter().collect();
        must_predicates.sort();
        let mut must_str_hashes: Vec<u64> = req.str_hashes.into_iter().collect();
        must_str_hashes.sort_unstable();
        let mut any_of_str_hashes: Vec<Vec<u64>> = req
            .any_of
            .into_iter()
            .filter(|group| !group.is_empty())
            .map(|group| group.into_iter().collect())
            .collect();
        // Check smaller disjunctions first.
        any_of_str_hashes.sort_by_key(Vec::len);

        Self {
            must_predicates,
            must_str_hashes,
            any_of_str_hashes,
        }
    }

    /// Returns `true` if `string_hashes` satisfies all string prerequisites (always `true`
    /// when `string_hashes` is `None`).
    #[must_use]
    pub(crate) fn strings_satisfied(&self, string_hashes: Option<&FxHashSet<u64>>) -> bool {
        let Some(present) = string_hashes else {
            return true;
        };
        if !self
            .must_str_hashes
            .iter()
            .all(|hash| present.contains(hash))
        {
            return false;
        }
        self.any_of_str_hashes
            .iter()
            .all(|group| group.iter().any(|hash| present.contains(hash)))
    }
}

/// Lattice element for must-requirements: `Top` means "unreachable / no derivation found
/// yet" (identity of intersection), `Some(req)` means every derivation requires `req`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReqSet {
    Top,
    Some(Req),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Req {
    predicates: BTreeSet<(String, usize)>,
    str_hashes: BTreeSet<u64>,
    any_of: BTreeSet<BTreeSet<u64>>,
}

impl ReqSet {
    fn empty() -> Self {
        Self::Some(Req::default())
    }

    fn union(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Top, _) | (_, Self::Top) => Self::Top,
            (Self::Some(a), Self::Some(b)) => {
                let mut out = a.clone();
                out.predicates.extend(b.predicates.iter().cloned());
                out.str_hashes.extend(b.str_hashes.iter().copied());
                out.any_of.extend(b.any_of.iter().cloned());
                Self::Some(out)
            }
        }
    }

    fn intersect(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Top, x) | (x, Self::Top) => x.clone(),
            (Self::Some(a), Self::Some(b)) => Self::Some(Req {
                predicates: a.predicates.intersection(&b.predicates).cloned().collect(),
                str_hashes: a.str_hashes.intersection(&b.str_hashes).copied().collect(),
                any_of: a.any_of.intersection(&b.any_of).cloned().collect(),
            }),
        }
    }
}

struct ProgramView<'a> {
    /// All Datalog rules from both the rule and the library.
    rules_by_head: FxHashMap<&'a str, Vec<&'a DfRule>>,
    /// Predicates that have ground facts in either the rule or the library.
    has_ground_facts: FxHashSet<&'a str>,
    /// Unary ground-string fact tables (predicates with >= 1 ground unary string fact and
    /// NO defining rules, e.g. `c_mem_fn("memset"). c_mem_fn("memcpy").`).
    unary_string_tables: FxHashMap<&'a str, BTreeSet<u64>>,
    /// Predicates defined in the library (already materialized in `Store` after
    /// `evaluate_library`, so they can be checked in `must_predicates`).
    library_preds: FxHashSet<&'a str>,
    /// Predicates defined in the rule itself (rules or ground facts).
    rule_preds: FxHashSet<&'a str>,
}

impl<'a> ProgramView<'a> {
    fn new(rule: &'a Rule, library: &'a Library) -> Self {
        let mut rules_by_head: FxHashMap<&'a str, Vec<&'a DfRule>> = FxHashMap::default();
        let mut has_ground_facts: FxHashSet<&'a str> = FxHashSet::default();
        let mut library_preds: FxHashSet<&'a str> = FxHashSet::default();
        let mut rule_preds: FxHashSet<&'a str> = FxHashSet::default();
        let mut unary_candidates: FxHashMap<&'a str, Option<BTreeSet<u64>>> = FxHashMap::default();

        for fact in &library.program.facts {
            let pred = fact.predicate.as_str();
            has_ground_facts.insert(pred);
            library_preds.insert(pred);
            record_unary_fact(&mut unary_candidates, fact);
        }
        for df_rule in &library.program.rules {
            let pred = df_rule.head.predicate.as_str();
            library_preds.insert(pred);
            rules_by_head.entry(pred).or_default().push(df_rule);
        }

        for fact in &rule.program.facts {
            let pred = fact.predicate.as_str();
            has_ground_facts.insert(pred);
            rule_preds.insert(pred);
            record_unary_fact(&mut unary_candidates, fact);
        }
        for df_rule in &rule.program.rules {
            let pred = df_rule.head.predicate.as_str();
            rule_preds.insert(pred);
            rules_by_head.entry(pred).or_default().push(df_rule);
        }

        // Only pure ground-string unary tables (no rules defining them) can serve as
        // sound finite disjunctions.
        let unary_string_tables = unary_candidates
            .into_iter()
            .filter(|(pred, _)| !rules_by_head.contains_key(pred))
            .filter_map(|(pred, set)| {
                let set = set?;
                (!set.is_empty() && set.len() <= 32).then_some((pred, set))
            })
            .collect();

        Self {
            rules_by_head,
            has_ground_facts,
            unary_string_tables,
            library_preds,
            rule_preds,
        }
    }

    fn is_raw_base(&self, pred: &str) -> bool {
        !self.rule_preds.contains(pred) && !self.library_preds.contains(pred)
    }

    fn is_store_pred(&self, pred: &str) -> bool {
        !self.rule_preds.contains(pred)
    }

    /// Computes which `(predicate, column_index)` pairs are guaranteed to hold values
    /// directly from a raw base predicate (never synthesized by ground facts or builtins).
    fn compute_base_sourced_columns(&self) -> FxHashMap<&'a str, Vec<bool>> {
        let mut arities: FxHashMap<&'a str, usize> = FxHashMap::default();
        for (&pred, rules) in &self.rules_by_head {
            if let Some(first) = rules.first() {
                arities.insert(pred, first.head.args.len());
            }
        }
        // Start optimistically at `true` for predicates defined solely by rules (greatest
        // fixed point), `false` for predicates with ground facts.
        let mut cols: FxHashMap<&'a str, Vec<bool>> = arities
            .iter()
            .map(|(&pred, &arity)| {
                let init = !self.has_ground_facts.contains(pred);
                (pred, vec![init; arity])
            })
            .collect();

        let is_col_base = |cols: &FxHashMap<&'a str, Vec<bool>>, pred: &str, col: usize| -> bool {
            if self.is_raw_base(pred) {
                return true;
            }
            cols.get(pred)
                .and_then(|vec| vec.get(col))
                .copied()
                .unwrap_or(false)
        };

        loop {
            let mut changed = false;
            for (&pred, rules) in &self.rules_by_head {
                if self.has_ground_facts.contains(pred) {
                    continue;
                }
                let Some(arity) = arities.get(pred).copied() else {
                    continue;
                };
                let mut next = vec![true; arity];
                for rule in rules {
                    let mut base_vars: FxHashSet<&str> = FxHashSet::default();
                    for clause in &rule.body {
                        let Clause::Atom(atom) = clause else {
                            continue;
                        };
                        for (col, term) in atom.args.iter().enumerate() {
                            if let Term::Var(var) = term
                                && is_col_base(&cols, &atom.predicate, col)
                            {
                                base_vars.insert(var.as_str());
                            }
                        }
                    }
                    for (col, head_term) in rule.head.args.iter().enumerate() {
                        if col >= arity {
                            break;
                        }
                        let ok = match head_term {
                            HeadTerm::Term(Term::Var(var)) => base_vars.contains(var.as_str()),
                            _ => false,
                        };
                        next[col] &= ok;
                    }
                }
                if cols.get(pred) != Some(&next) {
                    cols.insert(pred, next);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        cols
    }

    fn compute_pred_reqs(
        &self,
        base_cols: &FxHashMap<&'a str, Vec<bool>>,
    ) -> FxHashMap<&'a str, ReqSet> {
        let mut reqs: FxHashMap<&'a str, ReqSet> = FxHashMap::default();
        for &pred in self.rules_by_head.keys() {
            if self.has_ground_facts.contains(pred) {
                reqs.insert(pred, ReqSet::empty());
            } else {
                reqs.insert(pred, ReqSet::Top);
            }
        }
        for &pred in &self.has_ground_facts {
            reqs.entry(pred).or_insert_with(ReqSet::empty);
        }

        // Fixed-point iteration converges in <= number of predicates + 1 rounds.
        let max_iters = reqs.len() + 2;
        for _ in 0..max_iters {
            let mut changed = false;
            for (&pred, rules) in &self.rules_by_head {
                if self.has_ground_facts.contains(pred) {
                    continue;
                }
                let mut combined = ReqSet::Top;
                for rule in rules {
                    let body = self.body_req(&rule.body, &reqs, base_cols);
                    combined = combined.intersect(&body);
                }
                if reqs.get(pred) != Some(&combined) {
                    reqs.insert(pred, combined);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        reqs
    }

    fn body_req(
        &self,
        body: &[Clause],
        pred_reqs: &FxHashMap<&'a str, ReqSet>,
        base_cols: &FxHashMap<&'a str, Vec<bool>>,
    ) -> ReqSet {
        let is_col_base = |pred: &str, col: usize| -> bool {
            if self.is_raw_base(pred) {
                return true;
            }
            base_cols
                .get(pred)
                .and_then(|vec| vec.get(col))
                .copied()
                .unwrap_or(false)
        };

        // Variables bound in a base-sourced column of any positive atom in this body.
        let mut base_vars: FxHashSet<&str> = FxHashSet::default();
        for clause in body {
            let Clause::Atom(atom) = clause else {
                continue;
            };
            for (col, term) in atom.args.iter().enumerate() {
                if let Term::Var(var) = term
                    && is_col_base(&atom.predicate, col)
                {
                    base_vars.insert(var.as_str());
                }
            }
        }

        let mut total = ReqSet::empty();
        for clause in body {
            let Clause::Atom(atom) = clause else {
                continue;
            };
            let pred = atom.predicate.as_str();
            let mut atom_req = if let Some(known) = pred_reqs.get(pred) {
                known.clone()
            } else {
                ReqSet::empty()
            };
            if let ReqSet::Some(ref mut req) = atom_req {
                if self.is_store_pred(pred) {
                    req.predicates
                        .insert((atom.predicate.clone(), atom.args.len()));
                }
                for (col, term) in atom.args.iter().enumerate() {
                    if let Term::Const(Value::String(text)) = term
                        && is_col_base(pred, col)
                    {
                        req.str_hashes.insert(str_hash(text));
                    }
                }
                if atom.args.len() == 1
                    && let Term::Var(var) = &atom.args[0]
                    && base_vars.contains(var.as_str())
                    && let Some(table) = self.unary_string_tables.get(pred)
                {
                    req.any_of.insert(table.clone());
                }
            }
            total = total.union(&atom_req);
            if matches!(total, ReqSet::Top) {
                break;
            }
        }
        total
    }
}

fn record_unary_fact<'a>(
    candidates: &mut FxHashMap<&'a str, Option<BTreeSet<u64>>>,
    fact: &'a Atom,
) {
    let entry = candidates
        .entry(fact.predicate.as_str())
        .or_insert_with(|| Some(BTreeSet::new()));
    if fact.args.len() == 1
        && let Term::Const(Value::String(text)) = &fact.args[0]
    {
        if let Some(set) = entry {
            set.insert(str_hash(text));
        }
    } else {
        *entry = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Library;

    fn parse_rule(src: &str, lib: &Library) -> RulePrereq {
        let parsed = datafox::parse_program(src).expect("parse program");
        let rule = Rule {
            name: "test/r".to_owned(),
            severity: crate::severity::Severity::Deny,
            summary: String::new(),
            help: String::new(),
            path: std::path::PathBuf::new(),
            program: datafox::Program {
                facts: parsed.facts,
                rules: parsed.rules,
                queries: Vec::new(),
            },
            queries: parsed.queries,
            variables: Vec::new(),
            relations: Vec::new(),
            reads: Vec::new(),
            scope: crate::rules::Scope::Project,
            digest: semguard_cache::Digest::of_bytes(src.as_bytes()),
            focuses: Vec::new(),
            ignore: crate::config::IgnorePolicy::Allow,
        };
        RulePrereq::for_rule(&rule, lib)
    }

    fn parse_lib(src: &str) -> Library {
        let mut lib = Library::default();
        lib.program = datafox::parse_program(src).expect("parse lib");
        lib
    }

    #[test]
    fn extracts_required_constants_and_disjunctions_through_library() {
        let lib = parse_lib(
            r#"
c_call_name(Call, Name, Line) :-
  c:node(Call, "call_expression", Line, _, _),
  c:parent(Fn, Call, "function", _),
  c:text(Fn, Name).
"#,
        );
        let prereq = parse_rule(
            r#"
c_mem_fn("memset").
c_mem_fn("memcpy").
bad(File, Line) :-
  c:file(File),
  c_call_name(Call, Name, Line),
  c_mem_fn(Name),
  c:parent(Args, Call, "arguments", _),
  c:node(Sizeof, "sizeof_expression", _, _, _).
bad(File, Line)
"#,
            &lib,
        );
        assert!(
            prereq
                .must_str_hashes
                .contains(&str_hash("call_expression"))
        );
        assert!(prereq.must_str_hashes.contains(&str_hash("arguments")));
        assert!(
            prereq
                .must_str_hashes
                .contains(&str_hash("sizeof_expression"))
        );
        assert!(
            prereq
                .must_predicates
                .contains(&("c_call_name".to_owned(), 3))
        );
        assert_eq!(prereq.any_of_str_hashes.len(), 1);
        assert!(prereq.any_of_str_hashes[0].contains(&str_hash("memset")));
        assert!(prereq.any_of_str_hashes[0].contains(&str_hash("memcpy")));
    }

    #[test]
    fn intersects_disjunctive_clauses_and_ignores_negation() {
        let lib = Library::default();
        let prereq = parse_rule(
            r#"
hit(X) :- c:node(X, "if_statement", _, _, _), !c:node(X, "never_required", _, _, _).
hit(X) :- c:node(X, "while_statement", _, _, _).
found(File, Line) :- c:file(File), hit(X), c:node(X, _, Line, _, _).
found(File, Line)
"#,
            &lib,
        );
        // Neither "if_statement" nor "while_statement" is required in ALL branches, nor is
        // the negated "never_required".
        assert!(!prereq.must_str_hashes.contains(&str_hash("if_statement")));
        assert!(
            !prereq
                .must_str_hashes
                .contains(&str_hash("while_statement"))
        );
        assert!(!prereq.must_str_hashes.contains(&str_hash("never_required")));
        assert!(prereq.must_predicates.contains(&("c:node".to_owned(), 5)));
    }
}
