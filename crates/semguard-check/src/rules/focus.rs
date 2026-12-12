//! Identify a query's written subject without changing its bindings or answers.

use datafox::{Atom, Clause, Query, Term};

/// A variable naming the located subject of a positive atom, not an arbitrary
/// symbol or integer that happens to share its line or look like a node ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Focus {
    pub(crate) relation: String,
    pub(crate) subject: String,
}

impl Focus {
    /// One optional focus per query in a rule, so disjunctive queries can name
    /// different subject variables or relations.
    pub(crate) fn for_queries(queries: &[Query]) -> Vec<Option<Self>> {
        queries.iter().map(Self::in_query).collect()
    }

    fn in_query(query: &Query) -> Option<Self> {
        let clauses = query.clauses();
        let names_file = clauses.iter().any(|clause| matches!(clause,
            Clause::Atom(atom) if atom.predicate == "ts:file" && matches!(atom.args.as_slice(), [Term::Var(name)] if name == "File")
        ));
        let mut anchors = clauses.iter().filter_map(|clause| match clause {
            Clause::Atom(atom) => Self::in_atom(atom),
            Clause::Negated(_) | Clause::Builtin { .. } => None,
        });
        let first = anchors.next()?;
        if matches!(first.relation.as_str(), "ts:node" | "vue:node") && !names_file {
            return None;
        }
        anchors.all(|other| other == first).then_some(first)
    }

    fn in_atom(atom: &Atom) -> Option<Self> {
        let subject = match atom.args.as_slice() {
            [Term::Var(id), _, Term::Var(line), _, _]
                if matches!(atom.predicate.as_str(), "ts:node" | "vue:node") && line == "Line" =>
            {
                id
            }
            [Term::Var(id), .., Term::Var(file), Term::Var(line)]
                if semguard_lang_ts::has_source_span(&atom.predicate)
                    && file == "File"
                    && line == "Line" =>
            {
                id
            }
            _ => return None,
        };
        Some(Self {
            relation: atom.predicate.clone(),
            subject: subject.clone(),
        })
    }
}
