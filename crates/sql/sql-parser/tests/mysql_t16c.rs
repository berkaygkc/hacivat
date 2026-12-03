//! M5 Task 16c (R-M5-81): MySQL/MariaDB grammar completeness against Task 20's server
//! differential (CI run 46968950308 on MySQL 8.0.46/8.4.13 and MariaDB 10.6.28/10.11.19/11.4.13).
//! Every form here is one the servers read (their answer came after the whole statement, or was
//! `OK`), pinned per product; the probes of Tasks 15, 16 and 16b carry the same rows with their
//! server verdicts. Also pinned: the R-M5-75 forms Task 16b closed (Task 26's read corpus), the
//! `CREATE SPATIAL REFERENCE SYSTEM` carry and C-M5-12 (a labelled MariaDB block is one
//! statement).

#[path = "support/core.rs"]
mod core;
#[path = "support/mysql_stmt.rs"]
mod mysql_stmt;

use core::*;
use mysql_stmt::*;
use sql_parser::{ParseErrorCode as E, validate_strict};
use sql_syntax::{StmtKind as S, SyntaxKind as K};

// ---------------------------------------------------------------- queries

#[test]
fn select_options_names_and_joins_the_servers_read() {
    for text in [
        // `DISTINCT` and `DISTINCTROW` may repeat; `FULL` is an alias, never a join.
        "SELECT DISTINCT DISTINCT a FROM t",
        "SELECT DISTINCTROW DISTINCT a FROM t",
        "SELECT * FROM a FULL JOIN b ON a.x = b.x",
        "SELECT * FROM a NATURAL INNER JOIN b",
        "SELECT member FROM t",
        "SELECT SQL_CACHE a FROM t",
        "SELECT UTC_DATE, UTC_TIME, UTC_TIMESTAMP",
        "SELECT SUBSTR('abc' FROM 2), MID('abc' FROM 2 FOR 1)",
        "SELECT WEIGHT_STRING('a' AS CHAR(3))",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v INT PATH '$'))",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v INT PATH '$' NULL ON ERROR NULL ON EMPTY)) AS jt",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v INT PATH '$' DEFAULT 0 ON EMPTY)) AS jt",
    ] {
        accepts(text, S::Select);
    }
    for text in [
        // `ALL` with `DISTINCT` stays the servers' refusal; `FULL OUTER JOIN` is no join.
        "SELECT ALL DISTINCT a FROM t",
        "SELECT ALL ALL a FROM t",
        "SELECT * FROM a FULL OUTER JOIN b ON a.x = b.x",
        "SELECT member OF FROM t",
        "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$')) AS jt (x)",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v INT PATH '$' NULL ON EMPTY NULL ON EMPTY)) AS jt",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v INT PATH '$' DEFAULT -1 ON EMPTY)) AS jt",
    ] {
        rejects(text);
    }
}

#[test]
fn mysql_only_query_forms() {
    for text in [
        "SELECT offset FROM t",
        "SELECT returning FROM t",
        "SELECT a AS offset, b AS returning FROM t",
        "SELECT SUM(a) OVER (GROUPS 1 PRECEDING) FROM t",
        "SELECT NTH_VALUE(a, 2) FROM FIRST OVER (ORDER BY a) FROM t",
        "SELECT NTH_VALUE(a, 2) FROM LAST RESPECT NULLS OVER (ORDER BY a) FROM t",
        "SELECT LEAD(a) RESPECT NULLS OVER () FROM t",
        "SELECT FIRST_VALUE(a) IGNORE NULLS OVER (ORDER BY a) FROM t",
        "SELECT CAST(a AT TIME ZONE '+00:00' AS DATETIME) FROM t",
        "SELECT CAST(a AT TIME ZONE INTERVAL '+00:00' AS DATETIME(6)) FROM t",
        "SELECT CAST('2020-01-01' AS DATE ARRAY)",
        "SELECT a FROM t UNION SELECT b INTO @x FROM u",
        "SELECT 1 UNION SELECT 2 INTO @x",
        "TABLE t INTO @x",
        "TABLE t ORDER BY a LIMIT 1 INTO @x",
        "VALUES ROW(1) ORDER BY 1 INTO @x",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (b INT EXISTS PATH '$' NULL ON EMPTY)) AS jt",
    ] {
        accepts_in(text, mysql(), S::Select);
        rejects_in(text, mariadb());
    }
    for text in [
        // An `INTO` in an operand before another operator; `AT TIME ZONE` casts to DATETIME only;
        // `ARRAY` only right before the cast's `)`; `FROM FIRST` is `NTH_VALUE`'s.
        "SELECT a INTO @x FROM t UNION SELECT b FROM u",
        "SELECT a FROM t UNION SELECT b INTO @x FROM u UNION SELECT 3",
        "SELECT CAST(a AT TIME ZONE '+00:00' AS DATE) FROM t",
        "SELECT CONVERT(a, DATE ARRAY)",
        "SELECT LAG(a) FROM FIRST OVER () FROM t",
        "SELECT UPPER(a) RESPECT NULLS FROM t",
    ] {
        rejects_in(text, mysql());
    }
    // Known older servers are version gates.
    rejects_in(
        "SELECT CAST(a AT TIME ZONE '+00:00' AS DATETIME) FROM t",
        my_at(8, 0, 21),
    );
    rejects_in("SELECT CAST('2020-01-01' AS DATE ARRAY)", my_at(8, 0, 16));
}

#[test]
fn mariadb_only_query_forms() {
    for text in [
        "SELECT window FROM t",
        "SELECT a AS window FROM t",
        "SELECT CAST(a AS VARCHAR(10)) FROM t",
        "SELECT a FROM t FOR UPDATE WAIT 1",
        "SELECT a FROM t LOCK IN SHARE MODE WAIT 5",
        "SELECT a FROM t LIMIT ROWS EXAMINED 100",
        "SELECT a FROM t LIMIT 1 ROWS EXAMINED 100",
        "SELECT a FROM t LIMIT 1, 2 ROWS EXAMINED 100",
    ] {
        accepts_in(text, mariadb(), S::Select);
        rejects_in(text, mysql());
    }
    // MariaDB's `CURRENT_ROLE` is its niladic (a column name on MySQL).
    accepts("SELECT current_role FROM t", S::Select);
    // `UPDATE … LIMIT` takes no `ROWS EXAMINED`; `WAIT` takes a whole number.
    rejects_in("UPDATE t SET a = 1 LIMIT ROWS EXAMINED 5", mariadb());
    rejects_in("SELECT a FROM t FOR UPDATE WAIT x", mariadb());
}

#[test]
fn multi_table_update_reads_order_by_and_limit() {
    for text in [
        "UPDATE t, u SET t.a = 1 ORDER BY t.a",
        "UPDATE t JOIN u ON t.a = u.a SET t.a = 1 LIMIT 1",
        "UPDATE t PARTITION (p0), u SET t.a = 1 ORDER BY t.a LIMIT 1",
    ] {
        accepts(text, S::Update);
    }
    // A multi-table DELETE has no such place.
    rejects("DELETE t FROM t JOIN u ON t.a = u.a LIMIT 1");
}

// ---------------------------------------------------------------- DDL and utility

#[test]
fn alter_table_subcommands() {
    for text in [
        "ALTER TABLE t",
        "ALTER TABLE t TRUNCATE PARTITION p0, p1",
        "ALTER TABLE t TRUNCATE PARTITION ALL",
        "ALTER TABLE t ORDER BY a, b DESC",
        "ALTER TABLE t CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_bin",
        "ALTER TABLE t CONVERT TO CHARSET DEFAULT",
        "ALTER TABLE t EXCHANGE PARTITION p WITH TABLE u WITHOUT VALIDATION",
        "ALTER TABLE t DISABLE KEYS, ENABLE KEYS",
        "ALTER TABLE t DISCARD TABLESPACE",
        "ALTER TABLE t IMPORT PARTITION p0 TABLESPACE",
        "ALTER TABLE t DROP PARTITION p0, p1",
        "ALTER TABLE t COALESCE PARTITION 2",
        "ALTER TABLE t REMOVE PARTITIONING",
        "ALTER TABLE t FORCE",
        "ALTER TABLE t RENAME INDEX i TO j",
        "ALTER TABLE t RENAME KEY i TO j",
    ] {
        accepts(text, S::AlterTable);
    }
    for text in [
        "ALTER TABLE t ALTER INDEX i INVISIBLE",
        "ALTER TABLE t ALTER CHECK c NOT ENFORCED",
        "ALTER TABLE t ALTER CONSTRAINT c ENFORCED",
    ] {
        accepts_in(text, mysql(), S::AlterTable);
        rejects_in(text, mariadb());
    }
    rejects_in("ALTER TABLE t ALTER CHECK c NOT ENFORCED", my_at(8, 0, 15));
    for text in [
        "ALTER TABLE t ALTER INDEX i IGNORED",
        "ALTER TABLE t ALTER INDEX i NOT IGNORED",
        "ALTER TABLE t WAIT 5 ADD COLUMN c INT",
        "ALTER TABLE t NOWAIT DROP COLUMN c",
    ] {
        accepts_in(text, mariadb(), S::AlterTable);
        rejects_in(text, mysql());
    }
    rejects_in("ALTER TABLE t ALTER INDEX i IGNORED", maria_at(10, 5, 0));
    for text in [
        "ALTER TABLE t COALESCE PARTITION x",
        "ALTER TABLE t ALTER INDEX i",
        "ALTER TABLE t ADD COLUMN (a INT, b INT)",
        "ALTER TABLE t FORCE ROW",
    ] {
        rejects(text);
    }
}

#[test]
fn create_forms() {
    for text in [
        "CREATE TABLE t",
        "CREATE FUNCTION f RETURNS STRING SONAME 'udf.so'",
        "CREATE AGGREGATE FUNCTION f RETURNS INTEGER SONAME 'udf.so'",
        "CREATE FUNCTION IF NOT EXISTS f RETURNS REAL SONAME 'udf.so'",
    ] {
        let kind = if text.starts_with("CREATE TABLE") {
            S::CreateTable
        } else {
            S::CreateFunction
        };
        accepts(text, kind);
    }
    for text in [
        "CREATE DEFINER = u FUNCTION f RETURNS STRING SONAME 'udf.so'",
        "CREATE FUNCTION f RETURNS VARCHAR SONAME 'udf.so'",
        "CREATE FUNCTION f RETURNS STRING",
    ] {
        rejects(text);
    }
    for (text, kind) in [
        (
            "CREATE PROCEDURE IF NOT EXISTS p() BEGIN END",
            S::CreateProcedure,
        ),
        (
            "CREATE TRIGGER IF NOT EXISTS tr BEFORE INSERT ON t FOR EACH ROW SET NEW.a = 1",
            S::CreateTrigger,
        ),
    ] {
        accepts(text, kind);
        accepts_in(text, my_at(8, 0, 29), kind);
        rejects_in(text, my_at(8, 0, 28));
    }
    // MariaDB: DDL lock waits, ignored indexes, encryption options, role lists, nested NOT ATOMIC.
    for (text, kind) in [
        ("CREATE INDEX i ON t (a) WAIT 5", S::CreateIndex),
        ("CREATE INDEX i ON t (a) NOWAIT", S::CreateIndex),
        ("CREATE INDEX i ON t (a) IGNORED", S::CreateIndex),
        (
            "CREATE TABLE t (a INT, KEY k (a) NOT IGNORED)",
            S::CreateTable,
        ),
        ("DROP TABLE t NOWAIT", S::Drop),
        ("DROP TABLE IF EXISTS t WAIT 5", S::Drop),
        ("RENAME TABLE IF EXISTS t TO u", S::Rename),
        (
            "CREATE TABLE t (a INT) ENCRYPTED = YES ENCRYPTION_KEY_ID = 1",
            S::CreateTable,
        ),
        (
            "CREATE PROCEDURE p() BEGIN BEGIN NOT ATOMIC SELECT 1; END; END",
            S::CreateProcedure,
        ),
        (
            "CREATE AGGREGATE FUNCTION f(x INT) RETURNS INT BEGIN DECLARE s INT DEFAULT 0; \
             DECLARE CONTINUE HANDLER FOR NOT FOUND RETURN s; LOOP FETCH GROUP NEXT ROW; \
             SET s = s + x; END LOOP; END",
            S::CreateFunction,
        ),
    ] {
        accepts_in(text, mariadb(), kind);
        rejects_in(text, mysql());
    }
    accepts("CREATE ROLE IF NOT EXISTS reader, writer", S::CreateRole);
    for text in [
        "CREATE ROLE r, 'w'@'%'",
        "CREATE PROCEDURE p() BEGIN FETCH GROUP NEXT ROW; END",
        "DROP VIEW v NOWAIT",
    ] {
        rejects_in(text, mariadb());
    }
}

#[test]
fn utility_forms() {
    for (text, kind) in [
        ("KILL (SELECT id FROM t LIMIT 1)", S::Admin),
        (
            "KILL QUERY (WITH x AS (SELECT 1) SELECT * FROM x)",
            S::Admin,
        ),
        ("SET CHARSET DEFAULT", S::Set),
        ("SET CHARACTER SET DEFAULT", S::Set),
        ("SHOW CREATE SCHEMA IF NOT EXISTS db", S::Show),
        ("SHOW CREATE DATABASE IF NOT EXISTS db", S::Show),
    ] {
        accepts(text, kind);
    }
    for (text, kind) in [
        ("KILL (TABLE u)", S::Admin),
        ("KILL CONNECTION (VALUES ROW(1))", S::Admin),
        ("ALTER USER USER() IDENTIFIED BY 'x'", S::AlterOther),
        ("ANALYZE TABLE t DROP HISTOGRAM ON a, b", S::Analyze),
        (
            "ANALYZE TABLE t UPDATE HISTOGRAM ON a WITH 10 BUCKETS",
            S::Analyze,
        ),
        (
            "ANALYZE TABLE t UPDATE HISTOGRAM ON a USING DATA '{}'",
            S::Analyze,
        ),
    ] {
        accepts_in(text, mysql(), kind);
        rejects_in(text, mariadb());
    }
    for text in [
        "SHOW CREATE TABLE IF NOT EXISTS t",
        "ANALYZE TABLE t, u DROP HISTOGRAM ON a",
        "ALTER USER USER() IDENTIFIED BY 'x', u",
        "KILL (SELECT 1) 2",
    ] {
        rejects_in(text, mysql());
    }
    rejects_in(
        "ANALYZE TABLE t UPDATE HISTOGRAM ON a USING DATA '{}'",
        my_at(8, 0, 30),
    );
}

/// The `CREATE SPATIAL REFERENCE SYSTEM` carry (Task 35): one not-modelled statement (a note at
/// its head, no syntax errors inside), never read as `CREATE SPATIAL INDEX`; Strict fails closed.
#[test]
fn create_spatial_reference_system_is_one_not_modelled_statement() {
    for text in [
        "CREATE SPATIAL REFERENCE SYSTEM 4321 NAME 'x' DEFINITION 'x'",
        "CREATE SPATIAL REFERENCE SYSTEM IF NOT EXISTS 4321 NAME 'x' DEFINITION 'x' ORGANIZATION 'o' IDENTIFIED BY 4321",
    ] {
        for ctx in [mysql(), mariadb()] {
            let p = tolerant(text, ctx);
            assert_lossless(&p, text);
            assert_eq!(p.stmt_kinds, [S::Unknown], "{text}");
            assert_eq!(
                p.errors.iter().map(|e| e.code).collect::<Vec<_>>(),
                [E::NotModelled],
                "{text}"
            );
            assert!(validate_strict(&strict(text, ctx), &ctx).is_err(), "{text}");
        }
    }
    accepts("CREATE SPATIAL INDEX i ON t (g)", S::CreateIndex);
}

// ---------------------------------------------------------------- R-M5-75 (Task 16b's gaps)

/// R-M5-75: the read-corpus forms that had to close before Task 26 (Task 16b closed them; Task
/// 20's server evidence keeps `SHOW LOCALES` refused: no LOCALES plugin by default).
#[test]
fn r_m5_75_read_forms_stay_closed() {
    for ctx in [mysql(), mariadb()] {
        for text in [
            "SELECT * FROM JSON_TABLE('[1, 2, 3]', '$[*]' COLUMNS (v INT PATH '$')) AS jt",
            "SELECT jt.v FROM JSON_TABLE('[{\"v\": 1}]', '$[*]' COLUMNS (v INT PATH '$.v')) AS jt",
            "SHOW COUNT(*) WARNINGS",
            "SHOW COUNT(*) ERRORS",
        ] {
            let kind = if text.starts_with("SHOW") {
                S::Show
            } else {
                S::Select
            };
            accepts_in(text, ctx, kind);
        }
    }
    for text in ["SHOW AUTHORS", "SHOW CONTRIBUTORS"] {
        accepts_in(text, mariadb(), S::Show);
        rejects_in(text, mysql());
    }
    rejects("SHOW LOCALES");
}

// ---------------------------------------------------------------- C-M5-12

/// C-M5-12: a labelled MariaDB block is one statement. `lbl: BEGIN NOT ATOMIC … END lbl` is a
/// `Compound`; a top-level `[lbl:] LOOP|WHILE|REPEAT`, `IF` or `CASE` is one not-modelled
/// statement (its block a node inside the `UNKNOWN_STMT`), never cut at its first `;`.
#[test]
fn labelled_mariadb_blocks_are_one_statement() {
    accepts_in(
        "lbl: BEGIN NOT ATOMIC SELECT 1; SELECT 2; END lbl",
        mariadb(),
        S::Compound,
    );
    accepts_in(
        "lbl: BEGIN NOT ATOMIC DECLARE x INT DEFAULT 1; SELECT x; END",
        mariadb(),
        S::Compound,
    );
    rejects_in("lbl: BEGIN NOT ATOMIC SELECT 1; END other", mariadb());
    for (text, inner) in [
        ("lbl: LOOP SELECT 1; LEAVE lbl; END LOOP lbl", K::LOOP_STMT),
        ("lbl: WHILE 1 DO SELECT 1; END WHILE lbl", K::WHILE_STMT),
        ("REPEAT SELECT 1; UNTIL 1 END REPEAT", K::REPEAT_STMT),
        ("IF 1 THEN SELECT 1; ELSE SELECT 2; END IF", K::IF_STMT),
        ("CASE WHEN 1 THEN SELECT 1; END CASE", K::CASE_STMT),
        ("lbl: BEGIN SELECT 1; END lbl", K::COMPOUND_STMT),
    ] {
        let p = tolerant(text, mariadb());
        assert_lossless(&p, text);
        assert_eq!(p.stmt_kinds, [S::Unknown], "{text}");
        let r = root(&p);
        let stmts: Vec<_> = r.children().collect();
        assert_eq!(stmts.len(), 1, "{text}\n{}", dump(&r));
        assert_eq!(stmts[0].kind(), K::UNKNOWN_STMT, "{text}");
        assert!(
            stmts[0].children().any(|c| c.kind() == inner),
            "{text}\n{}",
            dump(&r)
        );
        assert_eq!(p.errors[0].code, E::NotModelled, "{text}");
        assert!(validate_strict(&strict(text, mariadb()), &mariadb()).is_err());
    }
    // MySQL has no top-level compound statement: unchanged (two unknown pieces, Strict rejects).
    let text = "lbl: BEGIN NOT ATOMIC SELECT 1; END lbl";
    assert_eq!(tolerant(text, mysql()).stmt_kinds.len(), 2);
    assert!(validate_strict(&strict(text, mysql()), &mysql()).is_err());
    // A script: the block and the statement after it.
    let text = "lbl: BEGIN NOT ATOMIC SELECT 1; END lbl; SELECT 2";
    let p = tolerant(text, mariadb());
    assert_eq!(p.stmt_kinds, [S::Compound, S::Select]);
}

// ---------------------------------------------------------------- m5-t16c-fr1

/// ## m5-t16c-fr1 (the hostile review): the forms the first round read too widely.
#[test]
fn fix_round_1_narrows_the_new_forms() {
    // I2: `ALTER TABLE … ORDER BY` takes column names only (`simple_ident_nospvar`).
    accepts(
        "ALTER TABLE t ORDER BY a, db.t.b DESC, c ASC",
        S::AlterTable,
    );
    for text in [
        "ALTER TABLE t ORDER BY (SELECT sys_exec('x'))",
        "ALTER TABLE t ORDER BY f(a)",
        "ALTER TABLE t ORDER BY a + 1",
        "ALTER TABLE t ORDER BY 1",
        "ALTER TABLE t ORDER BY @v",
    ] {
        rejects(text);
    }
    // M1: `ALTER USER USER()` takes `IDENTIFIED BY …` or `DISCARD OLD PASSWORD` only.
    for text in [
        "ALTER USER USER() IDENTIFIED BY 'x' REPLACE 'y' RETAIN CURRENT PASSWORD",
        "ALTER USER USER() IDENTIFIED BY RANDOM PASSWORD",
        "ALTER USER USER() DISCARD OLD PASSWORD",
    ] {
        accepts_in(text, mysql(), S::AlterOther);
    }
    for text in [
        "ALTER USER USER() IDENTIFIED WITH caching_sha2_password BY 'x'",
        "ALTER USER USER() IDENTIFIED WITH caching_sha2_password",
    ] {
        rejects_in(text, mysql());
    }
    // M2: a loadable function's name is one part.
    rejects("CREATE FUNCTION db.f RETURNS STRING SONAME 'x'");
    // M3: `FETCH GROUP NEXT ROW` stands in a stored aggregate function only.
    accepts_in(
        "CREATE AGGREGATE FUNCTION f(x INT) RETURNS INT BEGIN LOOP FETCH GROUP NEXT ROW; END LOOP; END",
        mariadb(),
        S::CreateFunction,
    );
    rejects_in(
        "CREATE FUNCTION f(x INT) RETURNS INT BEGIN LOOP FETCH GROUP NEXT ROW; END LOOP; END",
        mariadb(),
    );
    // The `TABLE` statement is MySQL 8.0.19+.
    accepts_in("TABLE t INTO @x", my_at(8, 0, 19), S::Select);
    for text in [
        "TABLE t",
        "TABLE t INTO @x",
        "SELECT * FROM t UNION TABLE u",
    ] {
        rejects_in(text, my_at(8, 0, 18));
    }
}
