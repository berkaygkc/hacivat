//! The statement dispatch: `(first keyword, second keyword?)` to a statement rule, per dialect
//! (alg/11 PARSE-02 `statement()`). Task 1a writes one row per statement head of Tasks 13-17,
//! each pointing at [`unknown_stmt`]; a grammar task replaces only its own rows' `parse`
//! (named lines). The core rules (`grammar/core/**`) are Task 4b's.
//!
//! `StmtFn` is the event parser's statement rule (Task 4a, `parser::StmtFn`): it parses the
//! statement's children and answers its kind; `parser::dispatch` opens and closes the node and
//! takes the `;` (every row keeps its head and kind).

use smallvec::SmallVec;
use sql_dialect::{DialectId, ServerVersion};
use sql_syntax::{DiagArg, StmtKind};

use crate::ParseErrorCode;
use crate::parser::Parser;

// ## m5-t35-fr1 (R-M5-88, named exception: Task 1a's file)
/// A version gate at the current token: `VersionGate` with the product and the first version
/// that has the construct (a known older server).
pub(crate) fn version_gate(p: &mut Parser<'_>, product: DialectId, at: ServerVersion) {
    let name = match product {
        DialectId::Postgres | DialectId::PgWire(_) => "PostgreSQL",
        DialectId::MySql => "MySQL",
        DialectId::MariaDb => "MariaDB",
        DialectId::Sqlite => "SQLite",
        _ => "",
    };
    let version = match product {
        // PostgreSQL's versions are major numbers from 10 on.
        DialectId::Postgres | DialectId::PgWire(_) if at.minor == 0 && at.patch == 0 => {
            at.major.to_string()
        }
        _ if at.patch == 0 => format!("{}.{}", at.major, at.minor),
        _ => format!("{}.{}.{}", at.major, at.minor, at.patch),
    };
    p.error_with(
        ParseErrorCode::VersionGate,
        SmallVec::from_iter([DiagArg::Sql(name.into()), DiagArg::Sql(version.into())]),
    );
}

pub(crate) mod core;
pub(crate) mod mysql;
pub(crate) mod pg;
pub(crate) mod sqlite;

/// A statement rule (`parser::StmtFn`).
pub(crate) use crate::parser::StmtFn;

/// The rule of a head whose grammar is not written yet (fail closed, F31): `NotImplemented` on
/// the head, then the statement as an `UNKNOWN_STMT` (Strict answers `NotImplemented`).
///
/// ## m5-t13: reached from inside a group (a data-modifying CTE body runs its dispatch row's rule
/// one `Parser::nest` level deep: `WITH t AS (MERGE …) SELECT …`), the statement ends at the `)`
/// that closes the group, never past it.
pub(crate) fn unknown_stmt(p: &mut Parser<'_>) -> StmtKind {
    p.error(ParseErrorCode::NotImplemented);
    if p.depth() == 0 {
        p.skip_unknown_statement();
    } else {
        core::finish_group(p);
    }
    StmtKind::Unknown
}

/// One row of a dialect's dispatch table. Keywords are upper-case ASCII; `"("` is a
/// parenthesised query.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StmtEntry {
    pub first: &'static str,
    pub second: Option<&'static str>,
    /// The head's main kind.
    pub kind: StmtKind,
    /// Every kind the row's rule may answer besides `Unknown` (fix round 2, I-B): the head's
    /// refinements in this dialect (`WITH` → the data-modifying statements, `CREATE OR` → every
    /// `OR REPLACE` object, MySQL `EXPLAIN tbl` → `Describe`, …). It holds `kind`. A rule that
    /// answers anything else makes an `ERROR` statement (`parser::dispatch`). A grammar task that
    /// needs another kind adds it to its own rows (named lines).
    pub kinds: &'static [StmtKind],
    pub parse: StmtFn,
}

/// The row `table` dispatches a statement to: `first` is the head word (`"("` for a parenthesised
/// query, `""` for anything else) and `second` the next word (`""` if none); ASCII
/// case-insensitive; a row whose second word matches beats a row without one.
pub(crate) fn find_row<'a>(
    table: &'a [StmtEntry],
    first: &str,
    second: &str,
) -> Option<&'a StmtEntry> {
    let mut found: Option<&StmtEntry> = None;
    for e in table {
        if first.is_empty() || !e.first.eq_ignore_ascii_case(first) {
            continue;
        }
        match e.second {
            Some(s) if s.eq_ignore_ascii_case(second) => return Some(e),
            Some(_) => {}
            None => {
                found.get_or_insert(e);
            }
        }
    }
    found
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

    use sql_dialect::{DialectCtx, PgWireFlavor};
    use sql_syntax::{SyntaxKind, SyntaxNode};

    use super::*;
    use crate::{Limits, ParseMode};

    const DIALECTS: [DialectId; 5] = [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Redshift),
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
    ];

    /// The seam fails closed: every row produces `UNKNOWN_STMT` with `NotImplemented` until
    /// its grammar lands (each row's rule run through the engine on its own head). ## m5-t04b
    /// (named exception): the `SELECT`, `(`, `INSERT`, `UPDATE` and `DELETE` rows run the core
    /// grammar (Task 4b) until their dialect task replaces them; they never answer
    /// `NotImplemented` and build their own statement node. ## m5-t13 (named exception): so do
    /// PostgreSQL's `WITH`, `VALUES` and `TABLE` rows (Task 13's grammar). ## m5-t14a (named
    /// exception): and PostgreSQL's `MERGE` row (Task 14a's grammar; its `INSERT`, `UPDATE`
    /// and `DELETE` rows run Task 14a's rules, checked as the core rows are). ## m5-t17 (named
    /// exception): every SQLite row runs Task 17's grammar (none answers `NotImplemented`).
    /// ## m5-t15 (named exception): so do MySQL's/MariaDB's `WITH`, `VALUES`, `TABLE` and
    /// `REPLACE` rows (Task 15's grammar; its `SELECT`, `(`, `INSERT`, `UPDATE` and `DELETE`
    /// rows are checked as the core rows are).
    #[test]
    fn every_row_points_at_unknown_stmt_until_its_grammar_lands() {
        let core: [(&str, StmtKind); 5] = [
            ("SELECT", StmtKind::Select),
            ("(", StmtKind::Select),
            ("INSERT", StmtKind::Insert),
            ("UPDATE", StmtKind::Update),
            ("DELETE", StmtKind::Delete),
        ];
        let pg_rows: [(&str, StmtKind); 4] = [
            ("WITH", StmtKind::Select),
            ("VALUES", StmtKind::Values),
            ("TABLE", StmtKind::Table),
            ("MERGE", StmtKind::Merge),
        ];
        // ## m5-t15: Task 15's rows (`WITH x` reads a WITH clause then expects a query; `VALUES
        // x` and `TABLE x` answer their own kinds, with errors on MariaDB where it has none).
        let my_rows: [(&str, StmtKind); 4] = [
            ("WITH", StmtKind::Select),
            ("VALUES", StmtKind::Values),
            ("TABLE", StmtKind::Table),
            ("REPLACE", StmtKind::Replace),
        ];
        for d in DIALECTS {
            assert!(!stmt_table(d).is_empty(), "{d:?}");
            let ctx = DialectCtx::new(d, None);
            let pg = matches!(d, DialectId::Postgres | DialectId::PgWire(_));
            for e in stmt_table(d) {
                let text = format!("{} {} x", e.first, e.second.unwrap_or(""));
                let p = crate::parser::parse_with(
                    &text,
                    &ctx,
                    ParseMode::Tolerant,
                    Limits::EDITOR,
                    e.parse,
                );
                // ## m5-t14b (named exception): every PostgreSQL row runs Task 13's, 14a's or
                // 14b's grammar, but the four heads outside R-M5-10's list (`CREATE ROLE`,
                // `CREATE USER`, `REINDEX`, `CHECKPOINT`), which stay the fail-closed stub.
                let pg_stub = matches!(
                    (e.first, e.second),
                    ("CREATE", Some("ROLE" | "USER")) | ("REINDEX" | "CHECKPOINT", None)
                );
                if pg && !pg_stub {
                    assert!(
                        !p.errors
                            .iter()
                            .any(|e| e.code == ParseErrorCode::NotImplemented),
                        "{d:?} {e:?}"
                    );
                    continue;
                }
                if d == DialectId::Sqlite {
                    assert!(
                        !p.errors
                            .iter()
                            .any(|e| e.code == ParseErrorCode::NotImplemented),
                        "{d:?} {e:?}"
                    );
                    continue;
                }
                let mysql = matches!(d, DialectId::MySql | DialectId::MariaDb);
                let pg_row = pg_rows
                    .iter()
                    .filter(|_| pg)
                    .chain(my_rows.iter().filter(|_| mysql))
                    .find(|(h, _)| e.second.is_none() && *h == e.first);
                if let Some((_, kind)) = core
                    .iter()
                    .find(|(h, _)| e.second.is_none() && *h == e.first)
                    .or(pg_row)
                {
                    assert_eq!(p.stmt_kinds, [*kind], "{d:?} {e:?}");
                    let root = SyntaxNode::new_root(p.green);
                    assert_eq!(
                        root.first_child().map(|n| n.kind()),
                        Some(kind.node_kind()),
                        "{d:?} {e:?}"
                    );
                    assert!(
                        !p.errors
                            .iter()
                            .any(|e| e.code == ParseErrorCode::NotImplemented),
                        "{d:?} {e:?}"
                    );
                    continue;
                }
                // ## m5-t16 (named exception): every other MySQL/MariaDB row runs Task 16's
                // grammar (none answers `NotImplemented`).
                if mysql {
                    assert!(
                        !p.errors
                            .iter()
                            .any(|e| e.code == ParseErrorCode::NotImplemented),
                        "{d:?} {e:?}"
                    );
                    continue;
                }
                assert_eq!(p.stmt_kinds, [StmtKind::Unknown], "{d:?} {e:?}");
                let root = SyntaxNode::new_root(p.green);
                assert_eq!(
                    root.first_child().map(|n| n.kind()),
                    Some(SyntaxKind::UNKNOWN_STMT),
                    "{d:?} {e:?}"
                );
                assert!(
                    p.errors
                        .iter()
                        .any(|e| e.code == ParseErrorCode::NotImplemented),
                    "{d:?} {e:?}"
                );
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

    /// Fix round 2, I-B: every row's kind set covers what its head can produce, and nothing is
    /// listed without an example. Each example is a statement of the dialect and the kind its
    /// grammar answers; the row it dispatches to must list that kind, and every (row, kind) pair
    /// of every table has an example (a single-kind row is its own head's example).
    #[test]
    fn every_rows_kinds_cover_what_its_head_can_produce() {
        use StmtKind as S;
        const PG: DialectId = DialectId::Postgres;
        const MY: DialectId = DialectId::MySql;
        const LITE: DialectId = DialectId::Sqlite;
        let examples: &[(DialectId, &str, StmtKind)] = &[
            (PG, "WITH x AS (SELECT 1) SELECT * FROM x", S::Select),
            (
                PG,
                "WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x",
                S::Insert,
            ),
            (PG, "WITH x AS (SELECT 1) UPDATE t SET a = 1", S::Update),
            (PG, "WITH x AS (SELECT 1) DELETE FROM t", S::Delete),
            (
                PG,
                "WITH x AS (SELECT 1) MERGE INTO t USING x ON true WHEN MATCHED THEN DELETE",
                S::Merge,
            ),
            (PG, "CREATE TABLE t AS SELECT 1", S::CreateTableAs),
            (PG, "CREATE TEMP TABLE t AS SELECT 1", S::CreateTableAs),
            (PG, "CREATE TEMP VIEW v AS SELECT 1", S::CreateView),
            (PG, "CREATE TEMP SEQUENCE s", S::CreateSequence),
            (PG, "CREATE TEMPORARY TABLE t AS SELECT 1", S::CreateTableAs),
            (PG, "CREATE TEMPORARY VIEW v AS SELECT 1", S::CreateView),
            (PG, "CREATE TEMPORARY SEQUENCE s", S::CreateSequence),
            (PG, "CREATE UNLOGGED TABLE t AS SELECT 1", S::CreateTableAs),
            (PG, "CREATE UNLOGGED SEQUENCE s", S::CreateSequence),
            (
                PG,
                "CREATE OR REPLACE FUNCTION f() RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql",
                S::CreateFunction,
            ),
            (
                PG,
                "CREATE OR REPLACE PROCEDURE p() AS $$ $$ LANGUAGE sql",
                S::CreateProcedure,
            ),
            (
                PG,
                "CREATE OR REPLACE TRIGGER g AFTER INSERT ON t EXECUTE FUNCTION f()",
                S::CreateTrigger,
            ),
            (PG, "CREATE TYPE c AS (a int)", S::CreateCompositeType),
            (PG, "ALTER TABLE t RENAME TO u", S::Rename),
            (PG, "ALTER SEQUENCE s RENAME TO u", S::Rename),
            (PG, "ALTER INDEX i SET TABLESPACE x", S::AlterTable),
            (PG, "ALTER VIEW v RENAME TO w", S::Rename),
            // ## m5-t14b (named exception): `SET SCHEMA` is `AlterObjectSchemaStmt`.
            (PG, "ALTER TABLE t SET SCHEMA s", S::AlterOther),
            (PG, "ALTER SEQUENCE s SET SCHEMA x", S::AlterOther),
            (PG, "GRANT r TO u", S::GrantRole),
            // ## m5-t13 (named exception): a query continues the PG `VALUES` and `TABLE` rows.
            (PG, "VALUES (1) ORDER BY 1", S::Select),
            (PG, "TABLE t UNION TABLE u", S::Select),
            (MY, "WITH x AS (SELECT 1) SELECT * FROM x", S::Select),
            (
                MY,
                "WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x",
                S::Insert,
            ),
            (MY, "WITH x AS (SELECT 1) UPDATE t SET a = 1", S::Update),
            (MY, "WITH x AS (SELECT 1) DELETE FROM t", S::Delete),
            // ## m5-t16d: MariaDB's `ANALYZE statement` is the statement's own kind.
            (MY, "ANALYZE SELECT 1", S::Select),
            (MY, "ANALYZE INSERT INTO t VALUES (1)", S::Insert),
            (MY, "ANALYZE REPLACE INTO t VALUES (1)", S::Replace),
            (MY, "ANALYZE UPDATE t SET a = 1", S::Update),
            (MY, "ANALYZE DELETE FROM t", S::Delete),
            (MY, "CREATE TABLE t AS SELECT 1", S::CreateTableAs),
            (MY, "CREATE TEMPORARY TABLE t AS SELECT 1", S::CreateTableAs),
            (
                MY,
                "CREATE OR REPLACE FUNCTION f() RETURNS int RETURN 1",
                S::CreateFunction,
            ),
            (
                MY,
                "CREATE OR REPLACE PROCEDURE p() BEGIN END",
                S::CreateProcedure,
            ),
            (
                MY,
                "CREATE OR REPLACE TRIGGER g AFTER INSERT ON t FOR EACH ROW SET @a = 1",
                S::CreateTrigger,
            ),
            (
                MY,
                "CREATE OR REPLACE EVENT e ON SCHEDULE EVERY 1 DAY DO SELECT 1",
                S::CreateEvent,
            ),
            (MY, "CREATE OR REPLACE TABLE t (a int)", S::CreateTable),
            (
                MY,
                "CREATE OR REPLACE TABLE t AS SELECT 1",
                S::CreateTableAs,
            ),
            (MY, "CREATE OR REPLACE DATABASE d", S::CreateSchema),
            (MY, "CREATE OR REPLACE INDEX i ON t (a)", S::CreateIndex),
            (MY, "CREATE OR REPLACE SEQUENCE s", S::CreateSequence),
            (MY, "CREATE OR REPLACE USER u", S::CreateUser),
            (MY, "CREATE OR REPLACE ROLE r", S::CreateRole),
            (
                MY,
                "CREATE DEFINER = u PROCEDURE p() BEGIN END",
                S::CreateProcedure,
            ),
            (
                MY,
                "CREATE DEFINER = u FUNCTION f() RETURNS int RETURN 1",
                S::CreateFunction,
            ),
            (
                MY,
                "CREATE DEFINER = u TRIGGER g AFTER INSERT ON t FOR EACH ROW SET @a = 1",
                S::CreateTrigger,
            ),
            (
                MY,
                "CREATE DEFINER = u EVENT e ON SCHEDULE EVERY 1 DAY DO SELECT 1",
                S::CreateEvent,
            ),
            // ## m5-t15 (named exception): a query continues the MySQL `VALUES` and `TABLE` rows.
            (MY, "VALUES ROW(1) ORDER BY 1", S::Select),
            (MY, "TABLE t UNION TABLE u", S::Select),
            (MY, "BEGIN NOT ATOMIC SELECT 1; END", S::Compound),
            // ## m5-t16 (named exception): MariaDB's temporary sequence, MySQL's role grants
            // and `DROP PREPARE`.
            (MY, "CREATE TEMPORARY SEQUENCE s", S::CreateSequence),
            (MY, "GRANT r TO u", S::GrantRole),
            (MY, "DROP PREPARE s", S::Deallocate),
            (MY, "EXPLAIN t", S::Describe),
            (MY, "DESCRIBE SELECT 1", S::Explain),
            (MY, "DESC SELECT 1", S::Explain),
            (LITE, "WITH x AS (SELECT 1) SELECT * FROM x", S::Select),
            // ## m5-t17 (named exception): a query continues the SQLite `VALUES` row.
            (LITE, "VALUES (1) UNION SELECT 2 ORDER BY 1", S::Select),
            (
                LITE,
                "WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x",
                S::Insert,
            ),
            (
                LITE,
                "WITH x AS (SELECT 1) REPLACE INTO t SELECT * FROM x",
                S::Replace,
            ),
            (LITE, "WITH x AS (SELECT 1) UPDATE t SET a = 1", S::Update),
            (LITE, "WITH x AS (SELECT 1) DELETE FROM t", S::Delete),
            (LITE, "CREATE TABLE t AS SELECT 1", S::CreateTableAs),
            (LITE, "CREATE TEMP TABLE t AS SELECT 1", S::CreateTableAs),
            (LITE, "CREATE TEMP VIEW v AS SELECT 1", S::CreateView),
            (
                LITE,
                "CREATE TEMP TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END",
                S::CreateTrigger,
            ),
            (
                LITE,
                "CREATE TEMPORARY TABLE t AS SELECT 1",
                S::CreateTableAs,
            ),
            (LITE, "CREATE TEMPORARY VIEW v AS SELECT 1", S::CreateView),
            (
                LITE,
                "CREATE TEMPORARY TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END",
                S::CreateTrigger,
            ),
        ];
        // The head words of a text, as the dispatch reads them.
        fn heads(text: &str) -> (&str, &str) {
            if text.starts_with('(') {
                return ("(", "");
            }
            let mut words = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            (words.next().unwrap_or(""), words.next().unwrap_or(""))
        }
        let mut covered: BTreeSet<(usize, usize, StmtKind)> = BTreeSet::new();
        let tables = [PG, MY, LITE];
        for &(d, text, kind) in examples {
            let (first, second) = heads(text);
            let table = stmt_table(d);
            let row = find_row(table, first, second).unwrap_or_else(|| panic!("{d:?} {text}"));
            assert!(
                row.kinds.contains(&kind),
                "{d:?} {text}: {kind:?} not in {row:?}"
            );
            let t = tables.iter().position(|x| *x == d).unwrap();
            let r = table.iter().position(|e| std::ptr::eq(e, row)).unwrap();
            covered.insert((t, r, kind));
        }
        for (t, d) in tables.iter().enumerate() {
            for (r, e) in stmt_table(*d).iter().enumerate() {
                assert!(e.kinds.contains(&e.kind), "{d:?} {e:?}");
                assert!(!e.kinds.contains(&StmtKind::Unknown), "{d:?} {e:?}");
                // The row's own head is its main kind's example.
                let (first, second) = (e.first, e.second.unwrap_or(""));
                let own = find_row(stmt_table(*d), first, second).unwrap();
                assert!(std::ptr::eq(own, e), "{d:?} {e:?} is shadowed");
                covered.insert((t, r, e.kind));
                for k in e.kinds {
                    assert!(
                        covered.contains(&(t, r, *k)),
                        "{d:?} {} {:?}: {k:?} has no example",
                        e.first,
                        e.second
                    );
                }
            }
        }
        // Begin → Compound only on MySQL/MariaDB.
        assert!(
            !find_row(stmt_table(PG), "BEGIN", "")
                .unwrap()
                .kinds
                .contains(&S::Compound)
        );
        assert!(
            !find_row(stmt_table(LITE), "BEGIN", "")
                .unwrap()
                .kinds
                .contains(&S::Compound)
        );
    }
}
