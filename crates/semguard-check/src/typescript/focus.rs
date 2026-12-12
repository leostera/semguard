//! Resolve a rule's subject in the exact TypeScript source that supplied its facts.

use std::cell::OnceCell;
use std::cmp::Ordering;
use std::ops::Range;

use semguard_graph::{FactSet, FactValue};

use crate::Binding;
use crate::files::Answer;
use crate::rules::{Focus, Rule};
use crate::span::SourceText;

fn bytes(focus: &Focus, facts: &FactSet, answer: &Answer) -> Option<Range<usize>> {
    let (_, value) = answer
        .bindings
        .iter()
        .find(|(name, _)| *name == focus.subject)?;
    match value {
        Binding::Int(id) if matches!(focus.relation.as_str(), "ts:node" | "vue:node") => {
            let spans = if focus.relation == "vue:node" {
                "vue:node_span"
            } else {
                "ts:node_span"
            };
            unique_span(facts.get(spans), |row| {
                let [FactValue::Int(node), ..] = row else {
                    return Ordering::Less;
                };
                node.cmp(id)
            })
        }
        Binding::Str(id) => unique_span(facts.get("ts:source_span"), |row| {
            let [FactValue::Str(relation), FactValue::Str(subject), ..] = row else {
                return Ordering::Less;
            };
            relation
                .as_ref()
                .cmp(&focus.relation)
                .then_with(|| subject.as_ref().cmp(id))
        }),
        Binding::Int(_) => None,
    }
}

/// TypeScript extraction sorts and deduplicates its facts. Look up just the
/// matched subjects; if one has multiple written ranges, don't guess.
fn unique_span(
    rows: &[Vec<FactValue>],
    compare: impl Fn(&[FactValue]) -> Ordering,
) -> Option<Range<usize>> {
    let at = rows.partition_point(|row| compare(row).is_lt());
    let row = rows.get(at)?;
    if !compare(row).is_eq() || rows.get(at + 1).is_some_and(|next| compare(next).is_eq()) {
        return None;
    }
    let [.., FactValue::Int(start), FactValue::Int(end)] = row.as_slice() else {
        return None;
    };
    Some(usize::try_from(*start).ok()?..usize::try_from(*end).ok()?)
}

pub(super) fn locate(
    facts: &FactSet,
    path: &str,
    text: &str,
    rules: &[&Rule],
    found: &mut [Vec<(usize, Answer)>],
) {
    let source = OnceCell::new();
    for (rule, answers) in rules.iter().zip(found) {
        if rule.focuses.iter().all(Option::is_none) {
            continue;
        }
        for (query_index, answer) in answers {
            let Some(Some(focus)) = rule.focuses.get(*query_index) else {
                continue;
            };
            if let Some(bytes) = bytes(focus, facts, answer)
                && let Some(site) = &mut answer.site
                && site.file == path
                && let Some(span) = source.get_or_init(|| SourceText::new(text)).span(bytes)
                && span.start.line == site.line
            {
                site.span = Some(span);
            }
        }
    }
}
