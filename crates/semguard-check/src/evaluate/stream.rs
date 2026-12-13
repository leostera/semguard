//! Publish diagnostics that don't depend on what the rest of a check finds.

use semguard_cache::{FileCache, Inputs};
use std::path::Path;

use super::{Status, Violation, sort, suppress};
use crate::rules::Rule;

/// Receives a nonempty batch of new, unsuppressed violations. May be called from a worker
/// thread before the rest of the check finishes; batches need not be in report order.
pub type OnViolations<'a> = dyn Fn(&[Violation]) + Sync + 'a;

pub(crate) struct Stream<'a> {
    emit: &'a OnViolations<'a>,
    defer: &'a (dyn Fn(&Violation) -> bool + Sync),
    suppress: suppress::Filter<'a>,
}

impl<'a> Stream<'a> {
    pub(crate) fn new(
        emit: &'a OnViolations<'a>,
        defer: &'a (dyn Fn(&Violation) -> bool + Sync),
        rules: &[&'a Rule],
        root: &'a Path,
        inputs: &'a Inputs,
        cache: Option<&'a FileCache>,
    ) -> Self {
        Self {
            emit,
            defer,
            suppress: suppress::Filter::new(rules, root, inputs).with_cache(cache),
        }
    }

    pub(crate) fn found(&self, violations: impl Iterator<Item = Violation>) {
        // Which occurrence the baseline accepts depends on the final sort order.
        let mut ready: Vec<_> = violations
            .filter(|violation| !(self.defer)(violation))
            .collect();
        self.suppress(&mut ready);
        sort(&mut ready);
        self.emit(&ready);
    }

    pub(crate) fn suppress(&self, violations: &mut Vec<Violation>) {
        self.suppress.apply(violations);
    }

    pub(crate) fn finish(&self, violations: &[Violation]) {
        let remaining: Vec<_> = violations
            .iter()
            .filter(|v| v.status == Status::New && (self.defer)(v))
            .cloned()
            .collect();
        self.emit(&remaining);
    }

    fn emit(&self, violations: &[Violation]) {
        if !violations.is_empty() {
            (self.emit)(violations);
        }
    }
}
