//! The statement dispatch: `(first keyword, second keyword?)` to a statement rule, per dialect
//! (alg/11 PARSE-02 `statement()`). Task 1a writes one row per statement head of Tasks 13-17,
//! each pointing at [`unknown_stmt`]; a grammar task replaces only its own rows' `parse`
//! (named lines). The core rules (`grammar/core/**`) are Task 4b's.
//!
//! `StmtFn` is the seam's placeholder for the event parser's rule type; Task 4a changes it to
//! `fn(&mut Parser)` when the parser exists (every row keeps its head and kind).

use sql_dialect::DialectId;
use sql_syntax::{StmtKind, SyntaxKind};

pub(crate) mod core;
pub(crate) mod mysql;
pub(crate) mod pg;
pub(crate) mod sqlite;

/// A statement rule: the node kind it produces (Task 4a: `fn(&mut Parser)`).
pub(crate) type StmtFn = fn() -> SyntaxKind;

/// Tolerant mode's rule for a head without a grammar yet: `UNKNOWN_STMT` (Strict rejects it).
pub(crate) fn unknown_stmt() -> SyntaxKind {
    SyntaxKind::UNKNOWN_STMT
}

/// One row of a dialect's dispatch table. Keywords are upper-case ASCII; `"("` is a
/// parenthesised query.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StmtEntry {
    pub first: &'static str,
    pub second: Option<&'static str>,
    pub kind: StmtKind,
    pub parse: StmtFn,
}

/// The dispatch table of `d`; empty for a dialect with no grammar (every statement is then
/// `UNKNOWN_STMT`).
pub(crate) fn stmt_table(d: DialectId) -> &'static [StmtEntry] {
    match d {
        DialectId::Postgres | DialectId::PgWire(_) => &pg::STMT_TABLE,
        DialectId::MySql | DialectId::MariaDb => &mysql::STMT_TABLE,
        DialectId::Sqlite => &sqlite::STMT_TABLE,
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sql_dialect::PgWireFlavor;

    use super::*;

    const DIALECTS: [DialectId; 5] = [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Redshift),
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
    ];

    /// The seam fails closed: every row produces `UNKNOWN_STMT` until its grammar task.
    #[test]
    fn every_row_points_at_unknown_stmt_until_its_grammar_lands() {
        for d in DIALECTS {
            assert!(!stmt_table(d).is_empty(), "{d:?}");
            for e in stmt_table(d) {
                assert_eq!((e.parse)(), SyntaxKind::UNKNOWN_STMT, "{d:?} {e:?}");
            }
        }
        assert!(stmt_table(DialectId::SqlServer).is_empty());
        assert!(stmt_table(DialectId::Generic).is_empty());
    }

    #[test]
    fn heads_are_unique_upper_case_and_every_kind_has_a_row() {
        let mut kinds = BTreeSet::new();
        for d in DIALECTS {
            let mut heads = BTreeSet::new();
            for e in stmt_table(d) {
                assert!(heads.insert((e.first, e.second)), "{d:?}: duplicate {e:?}");
                for w in std::iter::once(e.first).chain(e.second) {
                    assert!(
                        w == "(" || w.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'),
                        "{d:?}: {w}"
                    );
                }
                kinds.insert(e.kind);
            }
        }
        let missing: Vec<_> = StmtKind::ALL
            .iter()
            .filter(|k| **k != StmtKind::Unknown && !kinds.contains(*k))
            .collect();
        // Kinds a second keyword refines inside the rule (no head of their own).
        let refined = [
            StmtKind::CreateTableAs,
            StmtKind::CreateCompositeType,
            StmtKind::GrantRole,
            StmtKind::Compound,
        ];
        assert!(
            missing.iter().all(|k| refined.contains(k)),
            "kinds with no dispatch row: {missing:?}"
        );
    }
}
