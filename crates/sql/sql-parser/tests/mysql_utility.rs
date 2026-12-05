//! M5 Task 16: the MySQL/MariaDB utility statements (SQL-PARSE-02 MySQL, P3): `SET`, `SHOW`,
//! `USE`, transactions, `XA`, `EXPLAIN`/`DESCRIBE`, `LOCK`/`UNLOCK`, `HANDLER`, `LOAD DATA`,
//! `PREPARE`/`EXECUTE`/`DEALLOCATE`, `CALL`, `DO`, `ANALYZE`, `GRANT`/`REVOKE`, and the admin
//! heads read for their kind only; goldens `tests/golden/mysql/utility/*.txt`. Every verdict is
//! Inferred from the vendor manuals until Task 20.

#[path = "support/core.rs"]
mod core;
#[path = "support/mysql_stmt.rs"]
mod mysql_stmt;

use core::*;
use mysql_stmt::*;
use sql_parser::mysql_readers::{ShowKind, secret_literals, show_kind};
use sql_parser::{ParseErrorCode as E, validate_strict};
use sql_syntax::{StmtKind as S, SyntaxKind as K};

#[test]
fn mysql_utility_goldens_match_their_trees() {
    check_goldens("utility", 30);
}

/// Every `SHOW` form is one `SHOW_STMT` whose leading words name its kind (the plan's cases
/// first).
#[test]
fn show_forms_have_kinds() {
    for (text, kind) in [
        ("SHOW TABLES", ShowKind::Tables),
        ("SHOW FULL COLUMNS FROM t LIKE 'a%'", ShowKind::Columns),
        ("SHOW PROCESSLIST", ShowKind::Processlist),
        (
            "SHOW FULL TABLES IN db WHERE Table_type = 'VIEW'",
            ShowKind::Tables,
        ),
        ("SHOW COLUMNS FROM t FROM db", ShowKind::Columns),
        ("SHOW INDEXES IN t", ShowKind::Index),
        ("SHOW CREATE TABLE t", ShowKind::Create),
        ("SHOW CREATE USER u", ShowKind::Create),
        ("SHOW SESSION STATUS LIKE 'x'", ShowKind::Status),
        ("SHOW VARIABLES", ShowKind::Variables),
        ("SHOW SCHEMAS", ShowKind::Databases),
        ("SHOW GRANTS FOR CURRENT_USER", ShowKind::Grants),
        ("SHOW ENGINE INNODB MUTEX", ShowKind::Engine),
        ("SHOW STORAGE ENGINES", ShowKind::Engines),
        ("SHOW WARNINGS LIMIT 1, 2", ShowKind::Warnings),
        ("SHOW ERRORS", ShowKind::Errors),
        ("SHOW MASTER LOGS", ShowKind::BinaryLogs),
        ("SHOW RELAYLOG EVENTS", ShowKind::RelaylogEvents),
        ("SHOW REPLICA STATUS", ShowKind::ReplicaStatus),
        ("SHOW TABLE STATUS", ShowKind::TableStatus),
        ("SHOW OPEN TABLES IN db", ShowKind::OpenTables),
        ("SHOW TRIGGERS LIKE 't%'", ShowKind::Triggers),
        ("SHOW EVENTS FROM db", ShowKind::Events),
        ("SHOW FUNCTION STATUS", ShowKind::RoutineStatus),
        ("SHOW PROCEDURE CODE p", ShowKind::RoutineCode),
        ("SHOW CHARSET", ShowKind::Charset),
        ("SHOW COLLATION LIKE 'utf8%'", ShowKind::Collation),
        ("SHOW PLUGINS", ShowKind::Plugins),
        ("SHOW PRIVILEGES", ShowKind::Privileges),
        ("SHOW PROFILES", ShowKind::Profiles),
    ] {
        accepts(text, S::Show);
        let n = stmt(text, mysql());
        assert_eq!(n.kind(), K::SHOW_STMT, "{text}");
        assert_eq!(show_kind(&n), Some(kind), "{text}");
    }
    // ## m5-t20-fr2 (named exception; server evidence, Task 20's differential): `SHOW BINARY LOG STATUS` is MySQL 8.2+, `SHOW
    // REPLICAS` MySQL 8.0.22+ (version gates; the probes hold them per version).
    for (text, kind) in [
        ("SHOW BINARY LOG STATUS", ShowKind::BinlogStatus),
        ("SHOW REPLICAS", ShowKind::ReplicaHosts),
    ] {
        accepts_in(text, my_at(8, 4, 0), S::Show);
        assert_eq!(show_kind(&stmt(text, my_at(8, 4, 0))), Some(kind), "{text}");
    }
    assert_eq!(show_kind(&stmt("SELECT 1", mysql())), None);
    // A form the grammar does not list fails closed.
    // ## m5-t16b: `SHOW COUNT(*) WARNINGS` is read now (`mysql_t16b.rs`).
    // ## m5-t16d (named exception; server evidence, Task 20's differential): so is `SHOW
    // PROFILE …` (`t16d.rs`).
    rejects("SHOW FOO");
    accepts("SHOW PROFILE CPU FOR QUERY 1", S::Show);
    assert_eq!(
        show_kind(&stmt("SHOW PROFILE CPU FOR QUERY 1", mysql())),
        Some(ShowKind::Profile)
    );
}

/// The admin heads (`KILL`, `FLUSH`, `RESET`, `PURGE`, `INSTALL`, `UNINSTALL`) are read for their
/// kind only: Strict accepts them as `Admin`, their arguments one opaque run that holds no node;
/// an executable comment or a second statement still fails.
#[test]
fn admin_heads_are_kind_only_and_strict_accepts_them() {
    for text in [
        "KILL 5",
        "KILL CONNECTION 5",
        "KILL QUERY 5",
        "FLUSH PRIVILEGES",
        "FLUSH LOCAL TABLES t1, t2 WITH READ LOCK",
        "FLUSH LOGS",
        "PURGE BINARY LOGS TO 'mysql-bin.010'",
        "INSTALL PLUGIN validate_password SONAME 'validate_password.so'",
        "UNINSTALL PLUGIN validate_password",
    ] {
        accepts(text, S::Admin);
        let n = stmt(text, mysql());
        assert_eq!(n.kind(), K::ADMIN_STMT, "{text}");
        assert!(n.children().next().is_none(), "{text}: {}", dump(&n));
    }
    for text in [
        "KILL",
        "FLUSH",
        "FLUSH TABLES /*!; DROP TABLE t */",
        "KILL ?",
    ] {
        rejects(text);
    }
    // ## m5-t20-fr2 (named exception; server evidence, Task 20's differential): `RESET MASTER`
    // and `PURGE MASTER LOGS` (removed in MySQL 8.4) and `RESET QUERY CACHE` (MariaDB's) per
    // product and version.
    for (text, ctxs) in [
        ("RESET MASTER", [my_at(8, 0, 40), mariadb()]),
        (
            "PURGE MASTER LOGS BEFORE NOW() - INTERVAL 3 DAY",
            [my_at(8, 0, 40), mariadb()],
        ),
        ("RESET QUERY CACHE", [mariadb(), maria_at(11, 4, 0)]),
    ] {
        for ctx in ctxs {
            accepts_in(text, ctx, S::Admin);
        }
    }
    // A second statement is never part of the opaque run.
    let text = "KILL 1; DROP TABLE t";
    assert_eq!(tolerant(text, mysql()).stmt_kinds, [S::Admin, S::Drop]);
    assert!(validate_strict(&strict(text, mysql()), &mysql()).is_err());
}

/// The secrets of account statements are in `SECRET_VALUE` nodes, whatever form carries them.
#[test]
fn secret_literals_are_identifiable() {
    for (text, ctx, secrets) in [
        ("CREATE USER u IDENTIFIED BY 'pw1'", mysql(), vec!["'pw1'"]),
        (
            "CREATE USER u IDENTIFIED BY 'a', v IDENTIFIED WITH sha256_password BY 'b'",
            mysql(),
            vec!["'a'", "'b'"],
        ),
        (
            "CREATE USER u IDENTIFIED WITH mysql_native_password AS '*ABCDEF'",
            mysql(),
            vec!["'*ABCDEF'"],
        ),
        (
            "CREATE USER u IDENTIFIED BY PASSWORD '*AB'",
            mariadb(),
            vec!["'*AB'"],
        ),
        (
            "CREATE USER u IDENTIFIED VIA ed25519 USING PASSWORD('pw2')",
            mariadb(),
            vec!["'pw2'"],
        ),
        (
            "ALTER USER u IDENTIFIED BY 'new' REPLACE 'old'",
            mysql(),
            vec!["'new'", "'old'"],
        ),
        ("SET PASSWORD = 'pw3'", mysql(), vec!["'pw3'"]),
        (
            "SET PASSWORD FOR u = PASSWORD('pw4')",
            mariadb(),
            vec!["'pw4'"],
        ),
        (
            "SET PASSWORD FOR 'u'@'%' = 'n' REPLACE 'o'",
            mysql(),
            vec!["'n'", "'o'"],
        ),
        (
            "GRANT SELECT ON *.* TO u IDENTIFIED BY 'pw5'",
            mariadb(),
            vec!["'pw5'"],
        ),
        (
            "CREATE USER u IDENTIFIED BY RANDOM PASSWORD",
            mysql(),
            vec![],
        ),
        ("CREATE USER u COMMENT 'not a secret'", mysql(), vec![]),
    ] {
        let p = tolerant(text, ctx);
        assert!(p.errors.is_empty(), "{text}: {:?}", p.errors);
        let got: Vec<String> = secret_literals(&root(&p))
            .into_iter()
            .map(|r| text[r].to_string())
            .collect();
        assert_eq!(got, secrets, "{text}");
    }
}

/// `SET` reads every scope; `ON` is a value; `SET PASSWORD` stands alone.
#[test]
fn set_forms() {
    accepts("SET autocommit = ON, sql_mode = 'ANSI'", S::Set);
    accepts("SET LOCAL x = 1", S::Set);
    accepts("SET @@x = @@y + 1", S::Set);
    accepts("SET NAMES latin1", S::Set);
    rejects("SET PASSWORD = 'a', @b = 1");
    rejects("SET @a");
    rejects("SET GLOBAL @a = 1");
    let n = stmt("SET @@session.sql_mode = 'ANSI'", mysql());
    let v = find(&n, K::VAR_EXPR).unwrap();
    assert_eq!(v.text().to_string(), "@@session.sql_mode");
}

/// `EXPLAIN` takes the statements `explainable_stmt` lists, as a child statement node
/// (`Explain`); a table is `Describe`. `EXPLAIN ANALYZE` runs its statement: the flag stays in
/// the tree.
#[test]
fn explain_targets() {
    for text in [
        "EXPLAIN SELECT 1",
        "EXPLAIN TABLE t",
        "EXPLAIN UPDATE t SET a = 1",
        "EXPLAIN REPLACE INTO t VALUES (1)",
        "EXPLAIN (SELECT 1)",
        "EXPLAIN WITH x AS (SELECT 1) SELECT * FROM x",
    ] {
        accepts_in(text, mysql(), S::Explain);
    }
    for text in [
        "EXPLAIN CREATE TABLE t (a INT)",
        "EXPLAIN SET @a = 1",
        "EXPLAIN EXPLAIN SELECT 1",
        "EXPLAIN SHOW TABLES",
    ] {
        rejects(text);
    }
    let n = stmt("EXPLAIN ANALYZE SELECT 1", mysql());
    assert!(find(&n, K::EXPLAIN_FLAG).is_some_and(|f| f.text() == "ANALYZE"));
    assert!(n.children().any(|c| c.kind() == K::SELECT_STMT));
}

/// ## m5-t26b (R-M5-99, supersedes m5-t16-fr1's query-only `EXPLAIN ANALYZE`): MySQL's
/// `EXPLAIN ANALYZE [FORMAT = TREE] UPDATE|DELETE …`, single- and multi-table (MySQL 8.0.46 and
/// 8.4.13 parse the single-table forms: Task 20's 1142 answers), is an `EXPLAIN_STMT` with the
/// `ANALYZE` flag and the write as its child statement node, read by the write's own rule.
/// `INSERT`/`REPLACE` under `ANALYZE`, a `FORMAT` before `ANALYZE`, and MariaDB's `EXPLAIN
/// ANALYZE` (its statement is `ANALYZE stmt`) stay errors.
#[test]
fn explain_analyze_of_update_and_delete() {
    for (text, child) in [
        ("EXPLAIN ANALYZE UPDATE t SET a = 1", K::UPDATE_STMT),
        (
            "EXPLAIN ANALYZE UPDATE t SET a = 1 WHERE id = 1",
            K::UPDATE_STMT,
        ),
        ("EXPLAIN ANALYZE DELETE FROM t", K::DELETE_STMT),
        (
            "EXPLAIN ANALYZE FORMAT = TREE DELETE FROM t",
            K::DELETE_STMT,
        ),
        (
            "EXPLAIN ANALYZE FORMAT=TREE UPDATE t SET a = 1 WHERE id = 1",
            K::UPDATE_STMT,
        ),
        (
            "EXPLAIN ANALYZE UPDATE t JOIN u ON u.id = t.id SET t.a = u.a WHERE u.b = 1",
            K::UPDATE_STMT,
        ),
        (
            "EXPLAIN ANALYZE UPDATE t, u SET t.a = u.a WHERE u.id = t.id",
            K::UPDATE_STMT,
        ),
        (
            "EXPLAIN ANALYZE DELETE t FROM t JOIN u ON u.id = t.id WHERE u.b = 1",
            K::DELETE_STMT,
        ),
        (
            "EXPLAIN ANALYZE DELETE FROM t USING t JOIN u ON u.id = t.id",
            K::DELETE_STMT,
        ),
        (
            "EXPLAIN ANALYZE FORMAT = TREE DELETE t, u FROM t JOIN u ON u.id = t.id",
            K::DELETE_STMT,
        ),
        (
            "EXPLAIN ANALYZE WITH x AS (SELECT 1 AS a) DELETE FROM t WHERE a IN (SELECT a FROM x)",
            K::DELETE_STMT,
        ),
        // ## m5-t26b fix round 1 (F3): `DESCRIBE` and `DESC` are `EXPLAIN` (one rule).
        (
            "DESCRIBE ANALYZE UPDATE t SET a = 1 WHERE id = 1",
            K::UPDATE_STMT,
        ),
        ("DESC ANALYZE DELETE FROM t", K::DELETE_STMT),
    ] {
        accepts_in(text, mysql(), S::Explain);
        accepts_in(text, my_at(8, 0, 46), S::Explain);
        accepts_in(text, my_at(8, 4, 13), S::Explain);
        let n = stmt(text, mysql());
        assert_eq!(n.kind(), K::EXPLAIN_STMT, "{text}");
        let options = n
            .children()
            .find(|c| c.kind() == K::EXPLAIN_OPTIONS)
            .unwrap_or_else(|| panic!("{text}: no options"));
        assert!(
            options
                .children()
                .any(|f| f.kind() == K::EXPLAIN_FLAG && f.text() == "ANALYZE"),
            "{text}"
        );
        let inner: Vec<K> = n
            .children()
            .map(|c| c.kind())
            .filter(|k| *k != K::EXPLAIN_OPTIONS)
            .collect();
        assert_eq!(inner, [child], "{text}");
        rejects_in(text, mariadb());
    }
    for text in [
        "EXPLAIN ANALYZE INSERT INTO t VALUES (1)",
        "EXPLAIN ANALYZE REPLACE INTO t VALUES (1)",
        "EXPLAIN ANALYZE FORMAT = TREE INSERT INTO t SELECT * FROM u",
        "EXPLAIN FORMAT = TREE ANALYZE DELETE FROM t",
        "EXPLAIN ANALYZE ANALYZE DELETE FROM t",
        "EXPLAIN ANALYZE EXPLAIN DELETE FROM t",
        "EXPLAIN ANALYZE DELETE",
        "EXPLAIN ANALYZE UPDATE t",
    ] {
        rejects(text);
    }
}

/// `LOAD DATA` reads a file: `LOCAL` and the file name stay in the node.
#[test]
fn load_data_shows_the_file() {
    let n = stmt("LOAD DATA LOCAL INFILE '/etc/passwd' INTO TABLE t", mysql());
    assert_eq!(n.kind(), K::LOAD_DATA_STMT);
    let words: Vec<String> = n
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .map(|t| t.text().to_string())
        .collect();
    assert!(words.contains(&"LOCAL".to_string()));
    assert!(words.contains(&"'/etc/passwd'".to_string()));
}

/// `GRANT role TO u` is `GrantRole` (no `ON`), `GRANT … ON … TO` `Grant`; Strict derives both
/// from the tree.
#[test]
fn grant_kinds_come_from_the_tree() {
    accepts("GRANT r TO u", S::GrantRole);
    accepts("GRANT SELECT ON t TO u", S::Grant);
    let p = tolerant("GRANT r TO u", mysql());
    assert_eq!(p.stmt_kinds, [S::GrantRole]);
    assert!(
        !p.errors.iter().any(|e| e.code == E::UnexpectedToken),
        "{:?}",
        p.errors
    );
}

/// The Task 16 rows answer kinds their dispatch rows list, and Strict reads the same kind: one
/// example per row of the MySQL/MariaDB table (the kinds test of `grammar/mod.rs` checks only the
/// head lookup).
#[test]
fn every_t16_row_answers_its_kind() {
    for (text, kind) in [
        ("CREATE TABLE t (a INT)", S::CreateTable),
        ("CREATE TEMPORARY TABLE t (a INT)", S::CreateTable),
        ("CREATE VIEW v AS SELECT 1", S::CreateView),
        ("CREATE OR REPLACE VIEW v AS SELECT 1", S::CreateView),
        (
            "CREATE ALGORITHM = UNDEFINED VIEW v AS SELECT 1",
            S::CreateView,
        ),
        ("CREATE DEFINER = u VIEW v AS SELECT 1", S::CreateView),
        (
            "CREATE SQL SECURITY DEFINER VIEW v AS SELECT 1",
            S::CreateView,
        ),
        ("CREATE INDEX i ON t (a)", S::CreateIndex),
        ("CREATE UNIQUE INDEX i ON t (a)", S::CreateIndex),
        ("CREATE FULLTEXT INDEX i ON t (a)", S::CreateIndex),
        ("CREATE SPATIAL INDEX i ON t (g)", S::CreateIndex),
        ("CREATE DATABASE d", S::CreateSchema),
        ("CREATE SCHEMA d", S::CreateSchema),
        (
            "CREATE FUNCTION f() RETURNS INT RETURN 1",
            S::CreateFunction,
        ),
        ("CREATE PROCEDURE p() BEGIN END", S::CreateProcedure),
        (
            "CREATE TRIGGER g AFTER INSERT ON t FOR EACH ROW SET @a = 1",
            S::CreateTrigger,
        ),
        (
            "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO SELECT 1",
            S::CreateEvent,
        ),
        ("CREATE USER u", S::CreateUser),
        ("CREATE ROLE r", S::CreateRole),
        ("ALTER TABLE t ADD b INT", S::AlterTable),
        ("ALTER VIEW v AS SELECT 1", S::AlterOther),
        ("RENAME TABLE a TO b", S::Rename),
        ("DROP TABLE t", S::Drop),
        ("DROP PREPARE s", S::Deallocate),
        ("TRUNCATE t", S::Truncate),
        ("GRANT SELECT ON t TO u", S::Grant),
        ("REVOKE SELECT ON t FROM u", S::Revoke),
        ("SET @a = 1", S::Set),
        ("RESET REPLICA", S::Admin),
        ("SHOW TABLES", S::Show),
        ("USE d", S::Use),
        ("BEGIN", S::Begin),
        ("START TRANSACTION", S::Begin),
        ("COMMIT", S::Commit),
        ("ROLLBACK", S::Rollback),
        ("SAVEPOINT s", S::Savepoint),
        ("RELEASE SAVEPOINT s", S::Release),
        ("XA RECOVER", S::Xa),
        ("EXPLAIN SELECT 1", S::Explain),
        ("EXPLAIN t", S::Describe),
        ("DESCRIBE t", S::Describe),
        ("DESCRIBE SELECT 1", S::Explain),
        ("DESC t", S::Describe),
        ("LOCK TABLES t READ", S::Lock),
        ("UNLOCK TABLES", S::Unlock),
        ("HANDLER t OPEN", S::Handler),
        ("PREPARE s FROM 'SELECT 1'", S::Prepare),
        ("EXECUTE s", S::Execute),
        ("DEALLOCATE PREPARE s", S::Deallocate),
        ("CALL p()", S::Call),
        ("DO 1", S::Do),
        ("LOAD DATA INFILE 'x' INTO TABLE t", S::LoadData),
        ("ANALYZE TABLE t", S::Analyze),
        ("KILL 1", S::Admin),
        ("FLUSH LOGS", S::Admin),
        ("PURGE BINARY LOGS TO 'x'", S::Admin),
        ("INSTALL PLUGIN p SONAME 'p.so'", S::Admin),
        ("UNINSTALL PLUGIN p", S::Admin),
    ] {
        accepts(text, kind);
        assert_eq!(tolerant(text, mysql()).stmt_kinds, [kind], "{text}");
    }
    for (text, kind) in [
        ("CREATE OR REPLACE TABLE t (a INT)", S::CreateTable),
        (
            "CREATE AGGREGATE FUNCTION f() RETURNS INT BEGIN RETURN 1; END",
            S::CreateFunction,
        ),
        ("CREATE SEQUENCE s", S::CreateSequence),
        ("CREATE TEMPORARY SEQUENCE s", S::CreateSequence),
        ("ALTER SEQUENCE s RESTART", S::AlterSequence),
        ("BEGIN NOT ATOMIC SELECT 1; END", S::Compound),
    ] {
        accepts_in(text, mariadb(), kind);
    }
}
