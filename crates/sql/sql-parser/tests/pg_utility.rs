//! M5 Task 14b: the PostgreSQL utility statements (SQL-PARSE-02 PG, R-M5-10's utility heads:
//! SET/RESET/SHOW, transactions, EXPLAIN, COPY, CALL, DO, LOCK, VACUUM/ANALYZE, PREPARE/
//! EXECUTE/DEALLOCATE, DECLARE/FETCH/MOVE/CLOSE, LISTEN/UNLISTEN/NOTIFY, DISCARD, REFRESH
//! MATERIALIZED VIEW), the supported kinds table (`pg_supported_kinds.toml`, R-M5-10) and the
//! data-modifying CTE rule of the statements that run another one (Task 14a's carry), as
//! goldens (`tests/golden/pg/utility/*.txt`) and as the plan's cases.

#[path = "support/core.rs"]
mod core;
#[path = "support/pg_stmt.rs"]
mod pg_stmt;

use std::collections::{BTreeMap, BTreeSet};

use core::*;
use pg_stmt::*;
use sql_parser::{ParseErrorCode as E, StrictParseError, validate_strict};
use sql_syntax::{StmtKind, SyntaxKind as K};

#[test]
fn utility_goldens_match_their_trees() {
    let n = check_goldens("utility");
    assert!(n >= 30, "{n} goldens");
}

/// The utility heads of R-M5-10's list and Task 14b's scope: each has a golden.
#[test]
fn every_pg_utility_construct_has_a_golden() {
    every_construct_has_a_golden(
        "utility",
        &[
            "SET",
            "SET TIME ZONE",
            "SET ROLE",
            "SET TRANSACTION",
            "RESET",
            "SHOW",
            "BEGIN",
            "START TRANSACTION",
            "COMMIT",
            "ROLLBACK",
            "SAVEPOINT",
            "RELEASE",
            "EXPLAIN",
            "EXPLAIN ANALYZE",
            "EXPLAIN options",
            "COPY FROM",
            "COPY query",
            "CALL",
            "DO",
            "LOCK",
            "VACUUM",
            "VACUUM flags",
            "ANALYZE",
            "PREPARE",
            "EXECUTE",
            "DEALLOCATE",
            "DECLARE",
            "FETCH",
            "MOVE",
            "CLOSE",
            "LISTEN",
            "UNLISTEN",
            "NOTIFY",
            "DISCARD",
            "REFRESH MATERIALIZED VIEW",
        ],
    );
}

// ---------------------------------------------------------------- the plan's cases

/// `EXPLAIN (ANALYZE)` and `ANALYZE true|on|1|yes` (and the other spellings of a utility
/// option's value: `false`, `off`, `0`, a string) inside an option list; the old `EXPLAIN
/// ANALYZE [VERBOSE]` flags (`ANALYSE` too). The explained statement is a child statement node.
#[test]
fn explain_analyze_option_spellings_parse() {
    for opts in [
        "ANALYZE",
        "ANALYZE true",
        "ANALYZE on",
        "ANALYZE 1",
        "ANALYZE yes",
        "ANALYZE false",
        "ANALYZE off",
        "ANALYZE 0",
        "ANALYZE 'on'",
        "ANALYSE",
        "analyze TRUE, verbose, costs off, buffers, format json",
        "FORMAT 'yaml', SUMMARY, TIMING false, WAL, SERIALIZE binary, MEMORY",
    ] {
        let text = format!("EXPLAIN ({opts}) DELETE FROM t");
        accepts(&text, StmtKind::Explain);
        let s = stmt(&text);
        let options = find(&s, K::EXPLAIN_OPTIONS).unwrap();
        assert!(options.children().all(|c| c.kind() == K::EXPLAIN_OPTION));
        // The explained statement is the EXPLAIN's child statement node.
        assert!(s.children().any(|c| c.kind() == K::DELETE_STMT), "{text}");
    }
    for text in [
        "EXPLAIN ANALYZE SELECT 1",
        "EXPLAIN ANALYSE VERBOSE SELECT 1",
        "EXPLAIN VERBOSE VALUES (1)",
        // A parenthesised query, not an option list.
        "EXPLAIN (SELECT 1)",
        "EXPLAIN ((SELECT 1) UNION (SELECT 2))",
        "EXPLAIN (VALUES (1))",
        "EXPLAIN (ANALYZE) (WITH x AS (SELECT 1) SELECT * FROM x)",
    ] {
        accepts(text, StmtKind::Explain);
    }
    for text in [
        "EXPLAIN () SELECT 1",
        "EXPLAIN (ANALYZE true true) SELECT 1",
        "EXPLAIN (ANALYZE =) SELECT 1",
        "EXPLAIN VERBOSE ANALYZE SELECT 1",
        "EXPLAIN (ANALYZE) EXPLAIN SELECT 1",
        "EXPLAIN CREATE TABLE t (a int)",
        "EXPLAIN DROP TABLE t",
        "EXPLAIN",
    ] {
        rejects(text);
    }
}

/// A statement outside R-M5-10's list (`CREATE SUBSCRIPTION …`) is an `UNKNOWN_STMT` (no error
/// in Tolerant: the editor does not mark valid SQL) and Strict rejects it.
#[test]
fn unsupported_utility_is_unknown_stmt_and_strict_fails() {
    for text in [
        "CREATE SUBSCRIPTION s CONNECTION 'dbname=x' PUBLICATION p",
        "ALTER SYSTEM SET work_mem = '64MB'",
        "SET CONSTRAINTS ALL DEFERRED",
        "PREPARE TRANSACTION 'x'",
        "COMMIT PREPARED 'x'",
        "REFRESH COLLATION VERSION ON DATABASE d",
        "CREATE DATABASE d",
        "SECURITY LABEL ON TABLE t IS 'x'",
        "IMPORT FOREIGN SCHEMA s FROM SERVER v INTO t",
    ] {
        let p = tolerant(text, pg());
        assert_lossless(&p, text);
        assert_eq!(p.stmt_kinds, [StmtKind::Unknown], "{text}");
        assert_eq!(
            root(&p).first_child().map(|n| n.kind()),
            Some(K::UNKNOWN_STMT),
            "{text}"
        );
        assert!(
            !p.errors.iter().any(|e| e.code != E::NotImplemented),
            "{text}: {:?}",
            p.errors
        );
        let s = strict(text, pg());
        assert!(
            matches!(
                validate_strict(&s, &pg()),
                Err(StrictParseError::Unparsed { .. } | StrictParseError::NotImplemented)
            ),
            "{text}: {:?}",
            validate_strict(&s, &pg())
        );
    }
}

/// `corpus/differential/pg_supported_kinds.toml` holds exactly R-M5-10's libpg_query nodes,
/// each mapped to the `StmtKind`s that stand for it; every kind a PostgreSQL dispatch row can
/// answer is mapped (as a supported node, or in the `also_accepted` table of statements Strict
/// accepts outside the list) and every mapped kind exists. The list is frozen at Task 14b's
/// review: a change is a ruling (R-M5-10).
#[test]
fn supported_kinds_table_matches_stmt_kinds() {
    const R_M5_10: &[&str] = &[
        "SelectStmt",
        "InsertStmt",
        "UpdateStmt",
        "DeleteStmt",
        "MergeStmt",
        "CreateStmt",
        "CreateTableAsStmt",
        "ViewStmt",
        "IndexStmt",
        "CreateSchemaStmt",
        "CreateSeqStmt",
        "AlterSeqStmt",
        "CreateEnumStmt",
        "CompositeTypeStmt",
        "CreateDomainStmt",
        "CreateFunctionStmt",
        "CreateTrigStmt",
        "CreateExtensionStmt",
        "CreatePolicyStmt",
        "AlterTableStmt",
        "RenameStmt",
        "DropStmt",
        "TruncateStmt",
        "CommentStmt",
        "GrantStmt",
        "GrantRoleStmt",
        "VariableSetStmt",
        "VariableShowStmt",
        "TransactionStmt",
        "ExplainStmt",
        "CopyStmt",
        "CallStmt",
        "DoStmt",
        "LockStmt",
        "VacuumStmt",
        "PrepareStmt",
        "ExecuteStmt",
        "DeallocateStmt",
        "DeclareCursorStmt",
        "FetchStmt",
        "ClosePortalStmt",
        "ListenStmt",
        "UnlistenStmt",
        "NotifyStmt",
        "DiscardStmt",
        "RefreshMatViewStmt",
    ];
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sql-testkit/corpus/differential/pg_supported_kinds.toml");
    let table = parse_kinds_table(&std::fs::read_to_string(path).unwrap());
    let supported: Vec<&str> = table
        .iter()
        .filter(|r| r.0 == "supported")
        .map(|r| r.1.as_str())
        .collect();
    assert_eq!(
        supported, R_M5_10,
        "the supported nodes, in R-M5-10's order"
    );
    let mut mapped: BTreeSet<StmtKind> = BTreeSet::new();
    let mut by_node: BTreeMap<&str, Vec<StmtKind>> = BTreeMap::new();
    for (_, node, kinds) in &table {
        assert!(!kinds.is_empty(), "{node}");
        for k in kinds {
            let kind = kind_named(k);
            assert_ne!(kind, StmtKind::Unknown, "{node}");
            mapped.insert(kind);
            by_node.entry(node.as_str()).or_default().push(kind);
        }
    }
    // Every kind a PostgreSQL row can answer, except the fail-closed stubs outside R-M5-10
    // (their rows answer `Unknown` and `NotImplemented`).
    let stubs = [
        StmtKind::CreateRole,
        StmtKind::CreateUser,
        StmtKind::Reindex,
        StmtKind::Checkpoint,
    ];
    let pg_kinds = pg_row_kinds();
    for k in &pg_kinds {
        if stubs.contains(k) {
            continue;
        }
        assert!(
            mapped.contains(k),
            "{k:?} has no libpg_query node in the table"
        );
    }
    for k in &mapped {
        assert!(
            pg_kinds.contains(k),
            "{k:?} is mapped but no PostgreSQL row answers it"
        );
    }
    // The mappings the statement kinds' meaning fixes (a probe of the review: a supported
    // kind whose mapping differs from libpg_query's node).
    let expect: &[(&str, &[StmtKind])] = &[
        (
            "SelectStmt",
            &[StmtKind::Select, StmtKind::Values, StmtKind::Table],
        ),
        (
            "CreateTableAsStmt",
            &[StmtKind::CreateTableAs, StmtKind::CreateMaterializedView],
        ),
        (
            "CreateFunctionStmt",
            &[StmtKind::CreateFunction, StmtKind::CreateProcedure],
        ),
        ("GrantStmt", &[StmtKind::Grant, StmtKind::Revoke]),
        ("GrantRoleStmt", &[StmtKind::GrantRole, StmtKind::Revoke]),
        ("VariableSetStmt", &[StmtKind::Set, StmtKind::Reset]),
        (
            "TransactionStmt",
            &[
                StmtKind::Begin,
                StmtKind::Commit,
                StmtKind::Rollback,
                StmtKind::Savepoint,
                StmtKind::Release,
            ],
        ),
        ("VacuumStmt", &[StmtKind::Vacuum, StmtKind::Analyze]),
        ("FetchStmt", &[StmtKind::Fetch]),
        ("AlterObjectSchemaStmt", &[StmtKind::AlterOther]),
    ];
    for (node, kinds) in expect {
        let got = by_node.get(node).cloned().unwrap_or_default();
        assert_eq!(&got, kinds, "{node}");
    }
}

/// `(table, node, kinds)` rows of the TOML file: `[[supported]]` and `[[also_accepted]]`
/// tables with `node = "…"` and `kinds = ["…", …]` (a small reader; no TOML crate here).
fn parse_kinds_table(text: &str) -> Vec<(String, String, Vec<String>)> {
    let mut rows = Vec::new();
    let mut table = String::new();
    let mut node: Option<String> = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(t) = line.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) {
            table = t.to_string();
            node = None;
        } else if let Some(v) = line.strip_prefix("node = ") {
            node = Some(v.trim_matches('"').to_string());
        } else if let Some(v) = line.strip_prefix("kinds = ") {
            let kinds = v
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|k| k.trim().trim_matches('"').to_string())
                .filter(|k| !k.is_empty())
                .collect();
            rows.push((
                table.clone(),
                node.take().expect("node before kinds"),
                kinds,
            ));
        } else {
            panic!("unexpected line: {line}");
        }
    }
    rows
}

/// Every kind a PostgreSQL dispatch row declares (its `kinds`), read from the parses of the
/// row heads (`stmt_kinds`) is not possible without running each, so from the rows' examples:
/// one statement per kind the PostgreSQL grammar answers.
fn pg_row_kinds() -> BTreeSet<StmtKind> {
    let examples = [
        "SELECT 1",
        "VALUES (1)",
        "TABLE t",
        "INSERT INTO t VALUES (1)",
        "UPDATE t SET a = 1",
        "DELETE FROM t",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
        "CREATE TABLE t (a int)",
        "CREATE TABLE t AS SELECT 1",
        "CREATE VIEW v AS SELECT 1",
        "CREATE MATERIALIZED VIEW m AS SELECT 1",
        "CREATE INDEX ON t (a)",
        "CREATE SCHEMA s",
        "CREATE SEQUENCE s",
        "ALTER SEQUENCE s RESTART",
        "CREATE TYPE e AS ENUM ('a')",
        "CREATE TYPE c AS (a int)",
        "CREATE DOMAIN d int",
        "CREATE FUNCTION f() RETURNS int AS 'x'",
        "CREATE PROCEDURE p() AS 'x'",
        "CREATE TRIGGER g AFTER INSERT ON t EXECUTE FUNCTION f()",
        "CREATE EXTENSION e",
        "CREATE POLICY p ON t",
        "ALTER TABLE t ADD a int",
        "ALTER TABLE t SET SCHEMA s",
        "ALTER TABLE t RENAME TO u",
        "DROP TABLE t",
        // ## m5-t26 (R-M5-92, named exception).
        "DROP OWNED BY r",
        "TRUNCATE t",
        "COMMENT ON TABLE t IS 'x'",
        "GRANT SELECT ON t TO u",
        "GRANT r TO u",
        "REVOKE r FROM u",
        "SET a = 1",
        "RESET a",
        "SHOW a",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT s",
        "RELEASE s",
        "EXPLAIN SELECT 1",
        "COPY t TO STDOUT",
        "CALL p()",
        "DO 'x'",
        "LOCK t",
        "VACUUM",
        "ANALYZE",
        "PREPARE p AS SELECT 1",
        "EXECUTE p",
        "DEALLOCATE p",
        "DECLARE c CURSOR FOR SELECT 1",
        "FETCH c",
        "CLOSE c",
        "LISTEN c",
        "UNLISTEN c",
        "NOTIFY c",
        "DISCARD ALL",
        "REFRESH MATERIALIZED VIEW m",
    ];
    let mut kinds = BTreeSet::new();
    for text in examples {
        let s = strict(text, pg());
        let kind = validate_strict(&s, &pg()).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        kinds.insert(kind);
    }
    // The stubs' rows (their kinds are declared, never answered).
    kinds.extend([
        StmtKind::CreateRole,
        StmtKind::CreateUser,
        StmtKind::Reindex,
        StmtKind::Checkpoint,
    ]);
    kinds
}

// ---------------------------------------------------------------- accepted forms

#[test]
fn session_and_transaction_statements() {
    for text in [
        "SET a = 1",
        "SET SESSION a.b TO 'x', 2, on, -1.5, DEFAULT_word",
        "SET LOCAL statement_timeout = DEFAULT",
        "SET work_mem FROM CURRENT",
        "SET TIME ZONE LOCAL",
        "SET TIME ZONE -8",
        "SET TIME ZONE INTERVAL '+00:00' HOUR TO MINUTE",
        "SET TIME ZONE america_ny",
        "SET ROLE NONE",
        "SET role TO admin",
        "SET SESSION AUTHORIZATION DEFAULT",
        "SET SCHEMA 'app'",
        "SET NAMES 'UTF8'",
        "SET TRANSACTION READ WRITE",
        "SET LOCAL TRANSACTION ISOLATION LEVEL READ COMMITTED DEFERRABLE",
        "SET search_path = \"$user\", public",
    ] {
        accepts(text, StmtKind::Set);
    }
    for text in [
        "RESET search_path",
        "RESET TIME ZONE",
        "RESET SESSION AUTHORIZATION",
        "RESET TRANSACTION ISOLATION LEVEL",
        "RESET s.x",
    ] {
        accepts(text, StmtKind::Reset);
    }
    for text in ["SHOW ALL", "SHOW TIME ZONE", "SHOW search_path"] {
        accepts(text, StmtKind::Show);
    }
    for (text, kind) in [
        ("BEGIN", StmtKind::Begin),
        ("BEGIN WORK", StmtKind::Begin),
        ("BEGIN TRANSACTION READ ONLY, DEFERRABLE", StmtKind::Begin),
        (
            "START TRANSACTION ISOLATION LEVEL READ UNCOMMITTED",
            StmtKind::Begin,
        ),
        ("COMMIT", StmtKind::Commit),
        ("COMMIT TRANSACTION AND CHAIN", StmtKind::Commit),
        ("END WORK", StmtKind::Commit),
        ("ROLLBACK", StmtKind::Rollback),
        ("ROLLBACK WORK TO s", StmtKind::Rollback),
        ("ABORT AND NO CHAIN", StmtKind::Rollback),
        ("SAVEPOINT s", StmtKind::Savepoint),
        ("RELEASE s", StmtKind::Release),
    ] {
        accepts(text, kind);
    }
    for text in [
        "SET a = 1, b = 2",
        "SET a",
        "SET TIME ZONE utc_time_zone_with_keyword_select select",
        "SET TIME ZONE name",
        "SET SCHEMA app",
        "SET a.select = 1",
        "SET TRANSACTION",
        "SET TRANSACTION ISOLATION LEVEL SOMETIMES",
        "SHOW a.b",
        "SHOW a b",
        "START WORK",
        "ABORT TO s",
        "BEGIN DEFERRED",
        "SAVEPOINT",
    ] {
        rejects(text);
    }
}

#[test]
fn copy_call_do_lock_vacuum() {
    for text in [
        "COPY t FROM STDIN",
        "COPY s.t (a, b) FROM '/tmp/x.csv' WITH (FORMAT csv, HEADER match, DELIMITER ';', NULL '', FORCE_QUOTE *, ENCODING 'UTF8', DEFAULT '\\D')",
        "COPY t TO STDOUT (FORMAT binary)",
        "COPY t FROM PROGRAM 'cat x' CSV HEADER DELIMITER AS ',' NULL AS ''",
        "COPY (VALUES (1)) TO STDOUT",
        "COPY (DELETE FROM t RETURNING *) TO STDOUT",
        "COPY (WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d) TO STDOUT",
        "COPY t FROM STDIN WHERE a > 1",
        "COPY t TO STDOUT WITH BINARY",
    ] {
        accepts(text, StmtKind::Copy);
    }
    for text in [
        "CALL p()",
        "CALL s.p(1, 'x', b => 2)",
        "CALL p(VARIADIC ARRAY[1])",
    ] {
        accepts(text, StmtKind::Call);
    }
    for text in [
        "DO $$ BEGIN END $$",
        "DO LANGUAGE plpgsql 'BEGIN END'",
        "DO 'BEGIN END' LANGUAGE plpgsql",
    ] {
        accepts(text, StmtKind::Do);
    }
    for text in [
        "LOCK t",
        "LOCK TABLE ONLY a, b *, s.c IN ACCESS EXCLUSIVE MODE",
        "LOCK t IN SHARE UPDATE EXCLUSIVE MODE NOWAIT",
    ] {
        accepts(text, StmtKind::Lock);
    }
    for text in [
        "VACUUM",
        "VACUUM t",
        "VACUUM FULL t, u (a)",
        "VACUUM (FULL, SKIP_LOCKED true, INDEX_CLEANUP auto, PARALLEL 4)",
    ] {
        accepts(text, StmtKind::Vacuum);
    }
    for text in [
        "ANALYZE",
        "ANALYSE t",
        "ANALYZE (VERBOSE, SKIP_LOCKED) t (a, b)",
    ] {
        accepts(text, StmtKind::Analyze);
    }
    for text in [
        "COPY (SELECT 1) FROM STDIN",
        "COPY t TO STDIN",
        "COPY t FROM STDOUT",
        "COPY t TO STDOUT WHERE a > 1",
        "COPY BINARY t FROM STDIN",
        "COPY t FROM STDIN WITH",
        "COPY t FROM STDIN FORCE QUOTE *",
        "COPY (CREATE TABLE x (a int)) TO STDOUT",
        "COPY (EXPLAIN SELECT 1) TO STDOUT",
        "CALL p",
        "CALL coalesce(1)",
        "CALL p() OVER ()",
        "DO",
        "DO 'a' 'b'",
        "DO LANGUAGE 'plpgsql' 'x'",
        "LOCK t IN SHARE SHARE MODE",
        "LOCK t IN SHARE",
        "VACUUM ANALYZE FULL t",
        "VACUUM ONLY t",
        "ANALYZE FULL t",
    ] {
        rejects(text);
    }
    // MERGE as a preparable statement is PostgreSQL 17's.
    let merge =
        "COPY (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE RETURNING *) TO STDOUT";
    rejects_in(merge, pg_at(16));
    accepts_in(merge, pg_at(17), StmtKind::Copy);
}

#[test]
fn prepared_statements_cursors_and_notifications() {
    for text in [
        "PREPARE p AS SELECT 1",
        "PREPARE p (int, text[]) AS INSERT INTO t VALUES ($1, $2) RETURNING *",
        "PREPARE p AS WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        "PREPARE p AS VALUES (1)",
    ] {
        accepts(text, StmtKind::Prepare);
    }
    for text in ["EXECUTE p", "EXECUTE p (1, 'x', now())"] {
        accepts(text, StmtKind::Execute);
    }
    for text in ["DEALLOCATE p", "DEALLOCATE PREPARE ALL", "DEALLOCATE ALL"] {
        accepts(text, StmtKind::Deallocate);
    }
    for text in [
        "DECLARE c CURSOR FOR SELECT 1",
        "DECLARE c INSENSITIVE SCROLL CURSOR WITHOUT HOLD FOR VALUES (1)",
        "DECLARE c ASENSITIVE BINARY CURSOR FOR WITH x AS (SELECT 1) SELECT * FROM x",
    ] {
        accepts(text, StmtKind::DeclareCursor);
    }
    for text in [
        "FETCH c",
        "FETCH next",
        "FETCH NEXT FROM c",
        "FETCH PRIOR c",
        "FETCH ABSOLUTE 5 FROM c",
        "FETCH RELATIVE -1 c",
        "FETCH 10 IN c",
        "FETCH ALL FROM c",
        "FETCH BACKWARD ALL c",
        "FETCH FORWARD c",
        "MOVE LAST IN c",
        "FETCH FROM c",
    ] {
        accepts(text, StmtKind::Fetch);
    }
    for text in ["CLOSE c", "CLOSE ALL"] {
        accepts(text, StmtKind::ClosePortal);
    }
    accepts("LISTEN ch", StmtKind::Listen);
    accepts("UNLISTEN *", StmtKind::Unlisten);
    accepts("NOTIFY ch, 'x'", StmtKind::Notify);
    accepts("DISCARD PLANS", StmtKind::Discard);
    accepts(
        "REFRESH MATERIALIZED VIEW s.m WITH NO DATA",
        StmtKind::RefreshMaterializedView,
    );
    for text in [
        "PREPARE p AS CREATE TABLE t (a int)",
        "PREPARE p AS EXPLAIN SELECT 1",
        "PREPARE p",
        "EXECUTE p ()",
        "DECLARE c CURSOR FOR DELETE FROM t",
        "DECLARE c CURSOR FOR WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        "FETCH ALL",
        "FETCH 1.5 c",
        "FETCH ABSOLUTE c",
        "CLOSE",
        "NOTIFY ch, 1",
        "DISCARD everything",
        "REFRESH MATERIALIZED VIEW",
        "LISTEN select",
    ] {
        rejects(text);
    }
    rejects_in(
        "PREPARE p AS MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
        pg_at(16),
    );
    accepts_in(
        "PREPARE p AS MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
        pg_at(17),
        StmtKind::Prepare,
    );
}

// ---------------------------------------------------------------- statements that run another

/// The statement a utility statement runs is a child statement node with the kind its own row
/// answers (the classifier sees what `EXPLAIN ANALYZE`, `PREPARE`, `CREATE TABLE AS`, `COPY
/// (…)` and `DECLARE` run).
#[test]
fn inner_statements_are_child_statement_nodes() {
    for (text, outer, inner) in [
        (
            "EXPLAIN ANALYZE DELETE FROM t",
            K::EXPLAIN_STMT,
            K::DELETE_STMT,
        ),
        (
            "EXPLAIN (ANALYZE) UPDATE t SET a = 1",
            K::EXPLAIN_STMT,
            K::UPDATE_STMT,
        ),
        (
            "EXPLAIN ANALYZE INSERT INTO t VALUES (1)",
            K::EXPLAIN_STMT,
            K::INSERT_STMT,
        ),
        (
            "EXPLAIN MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
            K::EXPLAIN_STMT,
            K::MERGE_STMT,
        ),
        (
            "EXPLAIN ANALYZE CREATE TABLE t AS SELECT 1",
            K::EXPLAIN_STMT,
            K::CREATE_TABLE_STMT,
        ),
        (
            "EXPLAIN CREATE MATERIALIZED VIEW m AS SELECT 1",
            K::EXPLAIN_STMT,
            K::CREATE_VIEW_STMT,
        ),
        (
            "EXPLAIN REFRESH MATERIALIZED VIEW m",
            K::EXPLAIN_STMT,
            K::REFRESH_MATVIEW_STMT,
        ),
        ("EXPLAIN EXECUTE p (1)", K::EXPLAIN_STMT, K::EXECUTE_STMT),
        (
            "EXPLAIN DECLARE c CURSOR FOR SELECT 1",
            K::EXPLAIN_STMT,
            K::DECLARE_CURSOR_STMT,
        ),
        ("EXPLAIN VALUES (1)", K::EXPLAIN_STMT, K::VALUES_STMT),
        ("EXPLAIN TABLE t", K::EXPLAIN_STMT, K::TABLE_STMT),
        (
            "EXPLAIN WITH d AS (SELECT 1) DELETE FROM t",
            K::EXPLAIN_STMT,
            K::DELETE_STMT,
        ),
        (
            "PREPARE p AS DELETE FROM t",
            K::PREPARE_STMT,
            K::DELETE_STMT,
        ),
        (
            "COPY (UPDATE t SET a = 1 RETURNING *) TO STDOUT",
            K::COPY_STMT,
            K::UPDATE_STMT,
        ),
    ] {
        let s = stmt(text);
        assert_eq!(s.kind(), outer, "{text}");
        let children: Vec<K> = s
            .children()
            .map(|c| c.kind())
            .filter(|k| StmtKind::ALL.iter().any(|s| s.node_kind() == *k))
            .collect();
        assert_eq!(children, [inner], "{text}");
        let p = strict(text, pg());
        assert!(validate_strict(&p, &pg()).is_ok(), "{text}");
    }
}

/// Task 14a's carry: the data-modifying CTE rule ("WITH clause containing a data-modifying
/// statement must be at the top level") for the statements that run another one, as the
/// server analyses them: `EXPLAIN`, `PREPARE … AS`, `CREATE TABLE … AS` and `COPY (…)` run
/// their statement at the top level (allowed); a view's, a materialized view's and a cursor's
/// query refuse one (the server's "views must not contain data-modifying statements in WITH",
/// "materialized views must not use data-modifying statements in WITH", "DECLARE CURSOR must
/// not contain data-modifying statements in WITH"); deeper levels refuse one as before.
#[test]
fn data_modifying_ctes_follow_the_statement_that_runs_them() {
    let cte = "WITH d AS (DELETE FROM u RETURNING *) SELECT * FROM d";
    for (text, kind) in [
        (format!("EXPLAIN {cte}"), StmtKind::Explain),
        (format!("EXPLAIN ANALYZE {cte}"), StmtKind::Explain),
        (format!("EXPLAIN (ANALYZE) {cte}"), StmtKind::Explain),
        (format!("PREPARE p AS {cte}"), StmtKind::Prepare),
        (format!("CREATE TABLE t AS {cte}"), StmtKind::CreateTableAs),
        (
            format!("EXPLAIN CREATE TABLE t AS {cte}"),
            StmtKind::Explain,
        ),
        (format!("COPY ({cte}) TO STDOUT"), StmtKind::Copy),
        (
            "EXPLAIN WITH d AS (DELETE FROM u RETURNING *) INSERT INTO t SELECT * FROM d"
                .to_string(),
            StmtKind::Explain,
        ),
    ] {
        accepts(&text, kind);
        let s = stmt(&text);
        assert_eq!(find_all(&s, K::DELETE_STMT).len(), 1, "{text}");
    }
    for text in [
        format!("CREATE VIEW v AS {cte}"),
        format!("CREATE MATERIALIZED VIEW m AS {cte}"),
        format!("DECLARE c CURSOR FOR {cte}"),
        format!("EXPLAIN DECLARE c CURSOR FOR {cte}"),
        format!("EXPLAIN CREATE MATERIALIZED VIEW m AS {cte}"),
        format!("EXPLAIN SELECT * FROM ({cte}) s"),
        format!("COPY (SELECT * FROM ({cte}) s) TO STDOUT"),
        format!("PREPARE p AS SELECT EXISTS ({cte})"),
        format!("CREATE SCHEMA s CREATE VIEW v AS {cte}"),
    ] {
        let p = tolerant(&text, pg());
        assert!(
            has_error(&p, E::UnsupportedFeature),
            "{text}: {:?}",
            p.errors
        );
        rejects(&text);
    }
}

// ---------------------------------------------------------------- repaired trees

/// The PostgreSQL DDL and utility rows of Task 4a's `strict_rejects_every_repaired_tree`, over
/// Task 14b's goldens (`ddl` and `utility`): one to three token edits of each; a Tolerant parse
/// with an error is rejected by Strict, both trees are lossless and equal.
#[test]
fn strict_rejects_every_repaired_pg_ddl_and_utility_tree() {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, TestRunner};
    use sql_parser::{Limits, ParseMode, parse_statement};
    let seeds: Vec<String> = goldens("ddl")
        .into_iter()
        .chain(goldens("utility"))
        .map(|g| g.sql.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    const VOCAB: &[&str] = &[
        "CREATE",
        "TABLE",
        "VIEW",
        "INDEX",
        "ON",
        "AS",
        "SELECT",
        "(",
        ")",
        ",",
        "a",
        "1",
        "'x'",
        "NOT",
        "NULL",
        "DEFAULT",
        "CHECK",
        "UNIQUE",
        "PRIMARY",
        "KEY",
        "REFERENCES",
        "CONSTRAINT",
        "IF",
        "EXISTS",
        "WITH",
        "TO",
        "FROM",
        "ALL",
        "ONLY",
        "*",
        "=",
        ";",
        "EXPLAIN",
        "ANALYZE",
        "DELETE",
        "RETURNING",
        "COLLATE",
        "DEFERRABLE",
        "INITIALLY",
        "DEFERRED",
        "OR",
        "REPLACE",
        "TRIGGER",
        "FUNCTION",
        "RETURNS",
        "SETOF",
        "LANGUAGE",
        "$$ x $$",
        "SET",
        "RESET",
        "IN",
        "OUT",
        "VARIADIC",
        "GRANT",
        "OPTION",
        "FOR",
        "EACH",
        "ROW",
        "EXECUTE",
        "PREPARE",
        "CURSOR",
        "FETCH",
        "COPY",
        "STDIN",
        "STDOUT",
        "CSV",
        "-1",
    ];
    let (repaired, accepted) = big(move || {
        let mut runner = TestRunner::new(Config {
            cases: 6_000,
            failure_persistence: None,
            ..Config::default()
        });
        let repaired = std::cell::Cell::new(0u32);
        let accepted = std::cell::Cell::new(0u32);
        let ctx = pg();
        runner
            .run(
                &(
                    0..seeds.len(),
                    prop::collection::vec((0..3u8, any::<usize>(), 0..VOCAB.len()), 1..4),
                ),
                |(seed, edits)| {
                    let mut toks: Vec<String> =
                        seeds[seed].split(' ').map(str::to_string).collect();
                    for (op, i, w) in edits {
                        let i = i % (toks.len() + 1);
                        match op {
                            0 if i < toks.len() => {
                                toks.remove(i);
                            }
                            1 => toks.insert(i, VOCAB[w].to_string()),
                            _ if i < toks.len() => toks[i] = VOCAB[w].to_string(),
                            _ => {}
                        }
                    }
                    let text = toks.join(" ");
                    let t = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                    let s = parse_statement(&text, &ctx, ParseMode::Strict, Limits::EDITOR);
                    prop_assert!(root(&t).text() == text.as_str());
                    prop_assert_eq!(&t.green, &s.green);
                    prop_assert_eq!(&t.errors, &s.errors);
                    let verdict = validate_strict(&s, &ctx);
                    if !t.errors.is_empty() {
                        repaired.set(repaired.get() + 1);
                        prop_assert!(verdict.is_err(), "{text}: {:?}", t.errors);
                    } else if verdict.is_ok() {
                        accepted.set(accepted.get() + 1);
                    }
                    Ok(())
                },
            )
            .unwrap();
        (repaired.get(), accepted.get())
    });
    assert!(repaired > 1_000, "{repaired}");
    assert!(accepted > 50, "{accepted}");
}

// ---------------------------------------------------------------- Task 14a's review carries

/// The T14a review's carries, as the server reads them: an explicit `AS` takes any `ColId` as
/// a DML target's alias (`UPDATE t AS set SET …`); an `ON CONFLICT` target's element may be one
/// of `func_expr_windowless`'s special forms (`coalesce(a, b)`, `CAST(…)`, `current_date`,
/// `extract(…)`); a parenthesised top-level query with a writing CTE stays rejected (a
/// `known-reject` probe: the adopted `hostile_t14a_review.rs` counts a CTE under a
/// parenthesised query as nested, and Strict keeps failing closed there).
#[test]
fn t14a_review_carries() {
    for (text, kind) in [
        ("UPDATE t AS set SET a = 1", StmtKind::Update),
        (
            "UPDATE t AS current SET a = 1 RETURNING *",
            StmtKind::Update,
        ),
        ("DELETE FROM t AS set USING u WHERE true", StmtKind::Delete),
        (
            "INSERT INTO t VALUES (1) ON CONFLICT (coalesce(a, b)) DO NOTHING",
            StmtKind::Insert,
        ),
        (
            "INSERT INTO t VALUES (1) ON CONFLICT (CAST(a AS int), current_date) DO NOTHING",
            StmtKind::Insert,
        ),
        (
            "INSERT INTO t VALUES (1) ON CONFLICT (extract(year FROM a) COLLATE \"C\") DO UPDATE SET b = 1",
            StmtKind::Insert,
        ),
        (
            "INSERT INTO t VALUES (1) ON CONFLICT (nullif(a, 0), greatest(a, b)) WHERE a > 0 DO NOTHING",
            StmtKind::Insert,
        ),
    ] {
        accepts(text, kind);
    }
    for text in [
        "UPDATE t AS SET a = 1",
        "DELETE FROM t AS where",
        "INSERT INTO t VALUES (1) ON CONFLICT (coalesce(a, b) DESC) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (count(*) OVER ()) DO NOTHING",
        "(WITH d AS (DELETE FROM u RETURNING *) SELECT * FROM d)",
    ] {
        rejects(text);
    }
}
