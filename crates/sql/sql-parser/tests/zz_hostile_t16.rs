//! Throwaway hostile review probes for Task 16 (not for commit).

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_dialect::ClientFlavor;
use sql_parser::mysql_readers::secret_literals;
use sql_parser::validate_strict;
use sql_split::SplitMode;
use sql_syntax::{NodeOrToken, StmtKind, SyntaxKind as K, SyntaxNode};

fn is_stmt_node(k: K) -> bool {
    StmtKind::ALL.iter().any(|s| s.node_kind() == k)
        || matches!(
            k,
            K::IF_STMT
                | K::CASE_STMT
                | K::LOOP_STMT
                | K::WHILE_STMT
                | K::REPEAT_STMT
                | K::LEAVE_STMT
                | K::ITERATE_STMT
                | K::RETURN_STMT
                | K::DECLARE_STMT
                | K::DECLARE_HANDLER_STMT
                | K::OPEN_STMT
                | K::FETCH_CURSOR_STMT
                | K::CLOSE_CURSOR_STMT
                | K::SIGNAL_STMT
                | K::GET_DIAGNOSTICS_STMT
                | K::COMPOUND_STMT
        )
}

/// Words that start a statement with an effect; when one is in a tree, it must be the first
/// non-trivia token of a statement node (else a statement is hidden).
const HEADS: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "DROP", "CALL", "TRUNCATE", "GRANT", "REVOKE", "REPLACE",
    "ALTER", "CREATE", "RENAME", "LOAD", "PREPARE", "EXECUTE", "HANDLER", "TABLE", "VALUES",
    "SELECT", "WITH", "DO", "KILL", "FLUSH", "COMMIT", "ROLLBACK", "XA", "LOCK", "SET",
];

fn first_token(n: &SyntaxNode) -> Option<String> {
    n.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia())
        .map(|t| t.text().to_ascii_uppercase())
}

fn report(label: &str, text: &str, ctx: sql_dialect::DialectCtx) -> Option<StmtKind> {
    let s = strict(text, ctx);
    let v = validate_strict(&s, &ctx);
    let r = root(&s);
    let mut suspicious = Vec::new();
    for e in r.descendants_with_tokens() {
        if let NodeOrToken::Token(t) = e {
            let up = t.text().to_ascii_uppercase();
            if HEADS.contains(&up.as_str()) {
                let parent = t.parent().unwrap();
                let parent_is_head = is_stmt_node(parent.kind())
                    && first_token(&parent).as_deref() == Some(up.as_str());
                if !parent_is_head {
                    suspicious.push(format!("{}@{:?}", up, parent.kind()));
                }
            }
        }
    }
    let secrets: Vec<String> = secret_literals(&r)
        .into_iter()
        .map(|rg| text[usize::from(rg.start())..usize::from(rg.end())].to_string())
        .collect();
    println!(
        "[{label}] {:?} {:?}\n   text: {text}\n   strict: {v:?}\n   not-head words: {suspicious:?}\n   secrets: {secrets:?}",
        ctx.id, s.stmt_kinds
    );
    v.ok()
}

fn dumpit(text: &str, ctx: sql_dialect::DialectCtx) {
    let s = tolerant(text, ctx);
    println!("--- {text}\n{}\nerrors {:?}", dump(&root(&s)), s.errors);
}

#[test]
fn hostile_ctas_hidden_query() {
    for (t, ctx) in [
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) VALUES ROW(1)",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) VALUES ROW((TABLE u))",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) PARTITIONS 2 VALUES ROW((TABLE u))",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) TABLE u",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) VALUES (1)",
            mariadb(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) (SELECT 1)",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) (TABLE u)",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) ((SELECT 1))",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) ((TABLE u))",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) (VALUES ROW(1))",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) PARTITIONS 2 SUBPARTITION BY KEY(a) SELECT 1",
            mysql(),
        ),
        ("CREATE TABLE t (a INT) TABLE u", mysql()),
        ("CREATE TABLE t TABLE u", mysql()),
        ("CREATE TABLE t VALUES ROW(1)", mysql()),
        ("CREATE TABLE t (SELECT 1)", mysql()),
        ("CREATE TABLE t ((SELECT 1))", mysql()),
        ("CREATE TABLE t (a INT) (SELECT 1)", mysql()),
        ("CREATE TABLE t ENGINE=InnoDB SELECT 1", mysql()),
        ("CREATE TABLE t ENGINE=InnoDB TABLE u", mysql()),
        (
            "CREATE TABLE t (a INT) ENGINE=InnoDB VALUES ROW(1)",
            mysql(),
        ),
        ("CREATE TABLE t (a INT) COMMENT 'x' TABLE u", mysql()),
        ("CREATE TABLE t (a INT DEFAULT (SELECT 1))", mysql()),
        ("CREATE TABLE t (a INT DEFAULT ((TABLE u)))", mysql()),
        ("CREATE TABLE t (a INT CHECK ((TABLE u)))", mysql()),
        ("CREATE TABLE t (a INT AS ((TABLE u)))", mysql()),
        (
            "CREATE TABLE t (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN ((TABLE u)))",
            mysql(),
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY LIST (a) (PARTITION p0 VALUES IN ((TABLE u)))",
            mysql(),
        ),
    ] {
        report("ctas", t, ctx);
    }
}

#[test]
fn hostile_bodies() {
    let my = mysql();
    let ma = mariadb();
    for (t, ctx) in [
        (
            "CREATE PROCEDURE p() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION DELETE FROM t; SELECT 1; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN DECLARE EXIT HANDLER FOR NOT FOUND, SQLWARNING, 1062, SQLSTATE '23000' BEGIN DROP TABLE x; END; END",
            my,
        ),
        (
            "CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW FOLLOWS other DELETE FROM u",
            my,
        ),
        (
            "CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW PRECEDES other SET NEW.a = (SELECT 1)",
            my,
        ),
        (
            "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DELETE FROM t",
            my,
        ),
        (
            "CREATE EVENT e ON SCHEDULE AT CURRENT_TIMESTAMP + INTERVAL 1 HOUR ON COMPLETION PRESERVE DO CALL p()",
            my,
        ),
        ("ALTER EVENT e DO DELETE FROM t", my),
        (
            "ALTER EVENT e ON SCHEDULE EVERY 1 HOUR RENAME TO f ENABLE DO BEGIN DELETE FROM t; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() l1: REPEAT DELETE FROM t; UNTIL (SELECT 1) END REPEAT l1",
            my,
        ),
        (
            "CREATE PROCEDURE p() CASE WHEN CASE WHEN 1 THEN 1 END THEN DELETE FROM t; ELSE UPDATE t SET a=1; END CASE",
            my,
        ),
        (
            "CREATE PROCEDURE p() CASE (SELECT 1) WHEN 1 THEN DELETE FROM t; END CASE",
            my,
        ),
        (
            "CREATE PROCEDURE p() IF 1 THEN DELETE FROM t; ELSEIF 2 THEN INSERT INTO t VALUES (1); ELSE REPLACE INTO t VALUES (1); END IF",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN b: BEGIN DELETE FROM t; END b; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN DECLARE c CURSOR FOR SELECT * FROM t FOR UPDATE; OPEN c; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN DECLARE c CURSOR FOR TABLE t; OPEN c; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN DECLARE v INT DEFAULT (SELECT COUNT(*) FROM t); END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = (SELECT a FROM t); END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN GET DIAGNOSTICS CONDITION (SELECT 1) @x = MESSAGE_TEXT; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN SELECT 1 INTO OUTFILE '/tmp/x'; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN PREPARE s FROM 'DROP TABLE t'; EXECUTE s; END",
            my,
        ),
        (
            "CREATE FUNCTION f() RETURNS INT BEGIN PREPARE s FROM 'x'; RETURN 1; END",
            my,
        ),
        (
            "CREATE FUNCTION f() RETURNS INT BEGIN DO SLEEP(1); RETURN 1; END",
            my,
        ),
        (
            "CREATE FUNCTION f() RETURNS INT BEGIN ALTER EVENT e DO DELETE FROM t; RETURN 1; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN ALTER EVENT e DO DELETE FROM t; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN CREATE TABLE x SELECT * FROM t; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN CREATE TABLE x (a INT) PARTITION BY HASH(a) TABLE t; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN SET PASSWORD FOR u = 'Hvsecretqz'; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN CREATE USER u IDENTIFIED BY 'Hvsecretqz'; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN HANDLER t OPEN; HANDLER t READ FIRST; END",
            my,
        ),
        ("CREATE PROCEDURE p() BEGIN KILL 1; FLUSH TABLES; END", my),
        ("CREATE PROCEDURE p() BEGIN XA START 'x'; END", my),
        (
            "CREATE PROCEDURE p() BEGIN EXPLAIN ANALYZE DELETE FROM t; END",
            my,
        ),
        ("CREATE PROCEDURE p() BEGIN SHOW TABLES; END", my),
        (
            "CREATE PROCEDURE p() BEGIN /*!50000 DELETE FROM t; */ END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN SELECT 1; /*! DROP TABLE t */; END",
            my,
        ),
        ("CREATE PROCEDURE p() BEGIN END; DROP TABLE t", my),
        ("CREATE PROCEDURE p() SELECT 1; DROP TABLE t", my),
        ("CREATE PROCEDURE p() BEGIN SELECT 1; END p", my),
        ("CREATE PROCEDURE p() BEGIN SELECT 1; END commit", my),
        (
            "CREATE PROCEDURE p() commit: BEGIN SELECT 1; END commit",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN EXECUTE IMMEDIATE 'DROP TABLE t'; END",
            ma,
        ),
        ("EXECUTE IMMEDIATE 'DROP TABLE t'", ma),
        ("EXECUTE IMMEDIATE", ma),
        ("SET STATEMENT max_statement_time = 1 FOR DELETE FROM t", ma),
        ("SET statement = 1", my),
        (
            "BEGIN NOT ATOMIC DECLARE CONTINUE HANDLER FOR SQLEXCEPTION DELETE FROM t; INSERT INTO t VALUES (1); END",
            ma,
        ),
        ("BEGIN NOT ATOMIC l: LOOP LEAVE l; END LOOP l; END", ma),
        (
            "BEGIN NOT ATOMIC FOR r IN (SELECT 1) DO DELETE FROM t; END FOR; END",
            ma,
        ),
        (
            "CREATE PROCEDURE p() BEGIN WHILE 1 DO DELETE FROM t; END WHILE; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN DECLARE CONTINUE HANDLER FOR handler HANDLER t READ FIRST; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN DECLARE x CONDITION FOR SQLSTATE '1'; DECLARE CONTINUE HANDLER FOR x DELETE FROM t; END",
            my,
        ),
        (
            "CREATE DEFINER = CURRENT_USER PROCEDURE p() SQL SECURITY DEFINER MODIFIES SQL DATA DELETE FROM t",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN START TRANSACTION; COMMIT; END",
            my,
        ),
        (
            "CREATE PROCEDURE p() BEGIN SAVEPOINT s; ROLLBACK TO s; RELEASE SAVEPOINT s; END",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW SAVEPOINT s",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW SET autocommit = 1",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW LOCK TABLES t READ",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW FLUSH TABLES",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW RENAME TABLE a TO b",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW RESET MASTER",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW LOAD DATA INFILE 'x' INTO TABLE t",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW CALL p()",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW ANALYZE TABLE t",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW SET PASSWORD = 'x'",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW XA RECOVER",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW HANDLER t OPEN",
            my,
        ),
        (
            "CREATE TRIGGER tr AFTER UPDATE ON t FOR EACH ROW SET GLOBAL read_only = 1",
            my,
        ),
    ] {
        report("body", t, ctx);
    }
}

#[test]
fn hostile_secrets() {
    let my = mysql();
    let ma = mariadb();
    for (t, ctx) in [
        (
            "CREATE USER u IDENTIFIED BY 'Hvaqz' AND IDENTIFIED WITH authentication_ldap_sasl BY 'Hvbqz'",
            my,
        ),
        (
            "CREATE USER u IDENTIFIED WITH authentication_webauthn INITIAL AUTHENTICATION IDENTIFIED BY 'Hvaqz'",
            my,
        ),
        (
            "CREATE USER u IDENTIFIED WITH authentication_webauthn INITIAL AUTHENTICATION IDENTIFIED WITH caching_sha2_password AS 'Hvaqz'",
            my,
        ),
        (
            "ALTER USER u ADD 2FACTOR IDENTIFIED WITH authentication_ldap_sasl BY 'Hvaqz'",
            my,
        ),
        ("ALTER USER u MODIFY 2FACTOR IDENTIFIED BY 'Hvaqz'", my),
        (
            "ALTER USER u IDENTIFIED BY 'Hvaqz' REPLACE 'Hvbqz' RETAIN CURRENT PASSWORD",
            my,
        ),
        (
            "ALTER USER u IDENTIFIED WITH x BY 'Hvaqz' REPLACE 'Hvbqz'",
            my,
        ),
        (
            "ALTER USER u IDENTIFIED BY RANDOM PASSWORD REPLACE 'Hvbqz'",
            my,
        ),
        ("ALTER USER u DISCARD OLD PASSWORD", my),
        (
            "ALTER USER u IDENTIFIED VIA ed25519 USING PASSWORD('Hvaqz') OR unix_socket",
            ma,
        ),
        ("ALTER USER u IDENTIFIED VIA ed25519 USING 'Hvaqz'", ma),
        (
            "CREATE USER u IDENTIFIED VIA mysql_native_password USING PASSWORD('Hvaqz')",
            ma,
        ),
        (
            "CREATE USER u IDENTIFIED VIA mysql_native_password AS PASSWORD('Hvaqz')",
            ma,
        ),
        ("CREATE USER u IDENTIFIED BY PASSWORD('Hvaqz')", ma),
        ("CREATE USER u IDENTIFIED BY \"Hvaqz\"", my),
        ("CREATE USER u IDENTIFIED BY X'4876617a'", my),
        ("CREATE USER u IDENTIFIED BY _utf8mb4'Hvaqz'", my),
        ("CREATE USER u IDENTIFIED BY 'Hv' 'aqz'", my),
        (
            "CREATE USER u IDENTIFIED WITH 'mysql_native_password' BY 'Hvaqz'",
            my,
        ),
        (
            "CREATE USER u IDENTIFIED BY 'Hvaqz' PASSWORD EXPIRE INTERVAL 90 DAY COMMENT 'c'",
            my,
        ),
        (
            "CREATE USER u IDENTIFIED BY 'Hvaqz' ATTRIBUTE '{\"pw\": \"Hvbqz\"}'",
            my,
        ),
        ("SET PASSWORD = PASSWORD('Hvaqz')", my),
        (
            "SET PASSWORD FOR u = 'Hvaqz' REPLACE 'Hvbqz' RETAIN CURRENT PASSWORD",
            my,
        ),
        ("SET PASSWORD FOR u TO RANDOM REPLACE 'Hvbqz'", my),
        ("SET PASSWORD FOR u = ED25519_PASSWORD('Hvaqz')", ma),
        ("SET PASSWORD FOR u = PASSWORD('Hvaqz'), @a = 1", ma),
        ("SET @a = 1, PASSWORD = 'Hvaqz'", my),
        ("SET PASSWORD := 'Hvaqz'", my),
        ("GRANT SELECT ON *.* TO u IDENTIFIED BY 'Hvaqz'", my),
        (
            "GRANT SELECT ON *.* TO u IDENTIFIED BY PASSWORD '*Hvaqz'",
            ma,
        ),
        (
            "GRANT SELECT ON *.* TO u IDENTIFIED VIA ed25519 USING PASSWORD('Hvaqz')",
            ma,
        ),
        (
            "GRANT SELECT ON *.* TO u@h IDENTIFIED WITH x AS 'Hvaqz'",
            ma,
        ),
        ("CHANGE MASTER TO MASTER_PASSWORD = 'Hvaqz'", my),
        ("CHANGE REPLICATION SOURCE TO SOURCE_PASSWORD = 'Hvaqz'", my),
        ("START REPLICA USER = 'u' PASSWORD = 'Hvaqz'", my),
        ("START GROUP_REPLICATION USER = 'u', PASSWORD = 'Hvaqz'", my),
        (
            "CREATE SERVER s FOREIGN DATA WRAPPER mysql OPTIONS (USER 'u', PASSWORD 'Hvaqz')",
            my,
        ),
        ("ALTER SERVER s OPTIONS (PASSWORD 'Hvaqz')", my),
        ("CREATE TABLE t (a INT) PASSWORD = 'Hvaqz'", my),
        (
            "CREATE TABLE t (a INT) CONNECTION = 'mysql://u:Hvaqz@h/db/t'",
            my,
        ),
        ("CREATE TABLE t (a INT) ENCRYPTION = 'Y'", my),
        ("CREATE DATABASE d ENCRYPTION = 'Y'", my),
        ("ALTER INSTANCE ROTATE INNODB MASTER KEY", my),
        ("SELECT PASSWORD('Hvaqz')", ma),
        ("DO AES_ENCRYPT('x', 'Hvaqz')", my),
        ("FLUSH PRIVILEGES", my),
        ("RESET MASTER", my),
        ("INSTALL PLUGIN x SONAME 'Hvaqz'", my),
        ("PURGE BINARY LOGS BEFORE NOW()", my),
        ("KILL (TABLE u)", my),
        ("KILL f()", my),
        ("PURGE BINARY LOGS BEFORE f()", my),
        ("INSTALL COMPONENT 'file://x' SET GLOBAL x.y = f()", my),
        ("FLUSH TABLES WITH READ LOCK", my),
        ("RESET PERSIST", my),
        ("KILL ?", my),
        ("PREPARE s FROM 'CREATE USER u IDENTIFIED BY ''Hvaqz'''", my),
    ] {
        report("secret", t, ctx);
    }
}

#[test]
fn hostile_split_interplay() {
    let scripts = [
        "CREATE PROCEDURE p() SELECT 1; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN IF 1 THEN SELECT 1; END IF; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN CASE WHEN 1 THEN SELECT CASE WHEN 1 THEN 2 END; END CASE; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN REPEAT SELECT 1; UNTIL 1 END REPEAT; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN l: LOOP LEAVE l; END LOOP l; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN WHILE 1 DO SELECT 1; END WHILE; END; DROP TABLE t;",
        "CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW SET NEW.a = 1; DROP TABLE t;",
        "CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW IF 1 THEN SET NEW.a = 1; END IF; DROP TABLE t;",
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DELETE FROM t; DROP TABLE t;",
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO BEGIN DELETE FROM t; END; DROP TABLE t;",
        "SELECT 1 AS `begin`; DROP TABLE t;",
        "SELECT begin FROM t; DROP TABLE t;",
        "SELECT 1 AS begin; DROP TABLE t;",
        "SELECT `end`; DROP TABLE t;",
        "BEGIN; DELETE FROM t; COMMIT;",
        "BEGIN NOT ATOMIC SELECT 1; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT 'END;'; DROP TABLE x; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT 1; -- END;\n DROP TABLE x; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT 1 # END;\n; DROP TABLE x; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN END; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END\\g DROP TABLE t;",
        "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; END//\nDROP TABLE t//\nDELIMITER ;\n",
        "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; END; DROP TABLE t; //\nDELIMITER ;\n",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END\\d //\nDROP TABLE t//\n",
        "CREATE FUNCTION f() RETURNS INT RETURN 1; DROP TABLE t;",
        "CREATE FUNCTION f() RETURNS INT DETERMINISTIC BEGIN RETURN 1; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END DELIMITER ; DROP TABLE t;",
        "CREATE TABLE begin (a INT); DROP TABLE t;",
        "CREATE TABLE t (a INT) COMMENT 'begin'; DROP TABLE t;",
        "CREATE PROCEDURE `begin`() SELECT 1; DROP TABLE t;",
        "CREATE PROCEDURE p() SELECT * FROM `case`; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT * FROM t AS `if`; END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT IF(1,2,3); END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN SELECT REPEAT('a', 2); END; DROP TABLE t;",
        "CREATE PROCEDURE p() BEGIN DECLARE loop_v INT; END; DROP TABLE t;",
        "XA BEGIN 'x'; DELETE FROM t; XA END 'x';",
    ];
    for script in scripts {
        for ctx in [mysql(), mariadb()] {
            let split = sql_split::split_from(
                script,
                &ctx,
                ClientFlavor::MySqlCli,
                SplitMode::Execution,
                &Default::default(),
            );
            let units: Vec<&str> = split.statements().map(|s| &script[s.strict]).collect();
            println!("=== {:?} {script:?}\n  units: {units:?}", ctx.id);
            for u in units {
                if let Some(k) = report("unit", u, ctx) {
                    // An accepted unit holding a DROP that is not a head of its own node.
                    let _ = k;
                }
            }
        }
    }
}

#[test]
fn hostile_misc_kinds() {
    let my = mysql();
    let ma = mariadb();
    for (t, ctx) in [
        ("SET sql_mode = 'NO_BACKSLASH_ESCAPES'", my),
        ("SET SESSION sql_mode = 'ORACLE'", ma),
        ("SET GLOBAL general_log_file = '/etc/passwd'", my),
        ("SET PERSIST_ONLY secure_file_priv = ''", my),
        ("SET @@GLOBAL.read_only = 0", my),
        ("SET sql_log_bin = 0", my),
        ("SET @x = (SELECT a FROM t FOR UPDATE)", my),
        ("SET NAMES utf8mb4, @a = (DELETE FROM t)", my),
        ("DO (SELECT a FROM t)", my),
        ("DO RELEASE_LOCK('x'), GET_LOCK('x', 10)", my),
        ("CALL p", my),
        ("CALL p(), q()", my),
        ("CALL db.p((SELECT 1))", my),
        (
            "HANDLER t READ idx = ((SELECT 1)) WHERE (SELECT 1) LIMIT 1",
            my,
        ),
        (
            "LOAD DATA LOCAL INFILE '/etc/passwd' INTO TABLE t SET a = (SELECT 1)",
            my,
        ),
        ("LOAD DATA INFILE 'x' INTO TABLE t (@v) SET b = f(@v)", my),
        ("LOAD XML INFILE 'x' INTO TABLE t", my),
        ("SELECT * FROM t INTO OUTFILE '/tmp/x'", my),
        ("EXPLAIN ANALYZE DELETE FROM t", my),
        ("EXPLAIN FORMAT=TREE INSERT INTO t SELECT * FROM u", my),
        ("DESCRIBE DELETE FROM t", my),
        ("DESC t", my),
        ("EXPLAIN t", my),
        ("EXPLAIN (SELECT 1)", my),
        ("SHOW TABLES WHERE (SELECT f())", my),
        ("SHOW CREATE USER u", my),
        ("SHOW GRANTS FOR CURRENT_USER()", my),
        ("SHOW ENGINE INNODB STATUS", my),
        ("SHOW BINLOG EVENTS IN 'x' FROM 4 LIMIT 2", my),
        ("SHOW DROP TABLE t", my),
        ("SHOW TABLES; DROP TABLE t", my),
        ("XA START 'x'", my),
        ("XA COMMIT 'x' ONE PHASE", my),
        ("LOCK TABLES t WRITE, u AS x READ LOCAL", my),
        ("LOCK TABLE t IN EXCLUSIVE MODE", my),
        ("LOCK TABLES t", my),
        ("UNLOCK TABLES", my),
        ("PREPARE s FROM CONCAT('DROP', ' TABLE t')", my),
        ("PREPARE s FROM @q", my),
        ("EXECUTE s USING @a, @b", my),
        ("EXECUTE s", my),
        ("DEALLOCATE PREPARE s", my),
        ("DROP PREPARE s", my),
        ("RENAME TABLE a TO b, c TO d", my),
        ("RENAME USER a TO b", my),
        ("TRUNCATE t", my),
        ("ALTER TABLE t TRUNCATE PARTITION p0", my),
        ("ALTER TABLE t EXCHANGE PARTITION p WITH TABLE u", my),
        ("ALTER TABLE t ADD COLUMN c INT DEFAULT (SELECT 1)", my),
        ("ALTER TABLE t DISCARD TABLESPACE", my),
        ("ALTER DATABASE d READ ONLY = 1", my),
        ("ALTER VIEW v AS DELETE FROM t", my),
        ("CREATE VIEW v AS TABLE u", my),
        ("CREATE OR REPLACE VIEW v AS SELECT 1", my),
        ("CREATE OR REPLACE TABLE t SELECT * FROM u", ma),
        ("CREATE TABLE IF NOT EXISTS t REPLACE SELECT * FROM u", my),
        ("CREATE FUNCTION f RETURNS STRING SONAME 'x.so'", my),
        (
            "CREATE AGGREGATE FUNCTION f RETURNS STRING SONAME 'x.so'",
            my,
        ),
        (
            "CREATE AGGREGATE FUNCTION f(x INT) RETURNS INT BEGIN DECLARE CONTINUE HANDLER FOR NOT FOUND RETURN 0; LOOP FETCH GROUP NEXT ROW; END LOOP; END",
            ma,
        ),
        ("GRANT ALL ON *.* TO u WITH GRANT OPTION", my),
        ("GRANT PROXY ON a TO b", my),
        ("GRANT r1 TO u WITH ADMIN OPTION", my),
        ("REVOKE ALL PRIVILEGES, GRANT OPTION FROM u", my),
        ("ANALYZE TABLE t UPDATE HISTOGRAM ON c", my),
        ("CHECK TABLE t", my),
        ("OPTIMIZE TABLE t", my),
        ("REPAIR TABLE t", my),
        ("CACHE INDEX t IN c", my),
        ("SHUTDOWN", my),
        ("CLONE INSTANCE FROM u@h:3306 IDENTIFIED BY 'Hvaqz'", my),
        ("IF 1 THEN DELETE FROM t; END IF", my),
        ("DECLARE x INT", my),
        ("RETURN 1", my),
        ("LEAVE l", my),
        ("OPEN c", my),
        ("SIGNAL SQLSTATE '45000'", my),
        ("GET DIAGNOSTICS @a = NUMBER", my),
        ("IF 1 THEN DELETE FROM t; END IF", ma),
        ("SIGNAL SQLSTATE '45000'", ma),
        ("GET DIAGNOSTICS @a = NUMBER", ma),
        ("l: BEGIN SELECT 1; END l", ma),
        ("BEGIN NOT ATOMIC BEGIN NOT ATOMIC SELECT 1; END; END", ma),
        (
            "SELECT 1",
            sql_dialect::DialectCtx::new(sql_dialect::DialectId::MariaDb, None),
        ),
    ] {
        report("misc", t, ctx);
    }
    dumpit(
        "CREATE TABLE t (a INT) PARTITION BY HASH(a) VALUES ROW((TABLE u))",
        my,
    );
}

#[test]
fn hostile_pg_sqlite_effects() {
    for (t, ctx) in [
        ("CALL p", pg()),
        ("DO 1", pg()),
        ("DO 1, 2", pg()),
        ("LOCK TABLES t READ", pg()),
        ("LOCK INSTANCE FOR BACKUP", pg()),
        ("PREPARE s FROM 'x'", pg()),
        ("EXECUTE s USING @a", pg()),
        ("DROP PREPARE s", pg()),
        ("RENAME TABLE a TO b", pg()),
        ("CREATE OR REPLACE SEQUENCE s", pg()),
        ("CREATE SEQUENCE s INCREMENT = 1", pg()),
        ("CREATE SEQUENCE s NOCACHE", pg()),
        ("ALTER USER u IDENTIFIED BY 'x'", pg()),
        ("ALTER DATABASE d CHARACTER SET utf8", pg()),
        ("ALTER PROCEDURE p DETERMINISTIC", pg()),
        ("ALTER EVENT e DO SELECT 1", pg()),
        ("ROLLBACK RELEASE", pg()),
        ("ROLLBACK AND NO CHAIN NO RELEASE", pg()),
        (
            "SET GLOBAL TRANSACTION ISOLATION LEVEL READ COMMITTED",
            pg(),
        ),
        ("SET PASSWORD = 'x'", pg()),
        ("SHOW FULL COLUMNS FROM t", pg()),
        ("EXPLAIN t c", pg()),
        ("GRANT SELECT ON *.* TO u", pg()),
        ("GRANT SELECT ON db.* TO u", pg()),
        ("DROP USER u@h", pg()),
        ("CREATE DATABASE d", pg()),
        ("CREATE OR REPLACE SCHEMA s", pg()),
        ("IF 1 THEN SELECT 1; END IF", pg()),
        ("BEGIN NOT ATOMIC SELECT 1; END", pg()),
        ("DECLARE x INT", pg()),
        ("DECLARE c CURSOR FOR SELECT 1", pg()),
        ("RETURN 1", pg()),
        ("CREATE TABLE t (a INT, PRIMARY KEY (a) USING BTREE)", pg()),
        ("CREATE TABLE t (a INT) DEFAULT CHARSET = utf8", pg()),
        ("CREATE INDEX i ON t (a) USING BTREE", pg()),
        ("ANALYZE TABLE t", sqlite()),
        ("ANALYZE NO_WRITE_TO_BINLOG TABLE t", sqlite()),
        ("ANALYZE LOCAL TABLES t, u", sqlite()),
        ("ANALYZE TABLE t", pg()),
        ("IF 1 THEN SELECT 1; END IF", sqlite()),
        ("BEGIN NOT ATOMIC SELECT 1; END", sqlite()),
        ("DECLARE x INT", sqlite()),
        ("CALL p", sqlite()),
        ("DO 1", sqlite()),
        ("LOCK TABLES t READ", sqlite()),
        ("ROLLBACK RELEASE", sqlite()),
        ("SHOW TABLES", sqlite()),
        (
            "CREATE TABLE t (a INT, PRIMARY KEY (a) COMMENT 'x')",
            sqlite(),
        ),
        ("CREATE TABLE t (a INT) DEFAULT CHARSET utf8", sqlite()),
        ("CREATE TABLE t (a INT) PARTITION BY HASH(a)", sqlite()),
        ("CREATE TABLE t (a INT) PARTITION BY HASH(a)", pg()),
    ] {
        report("pgsqlite", t, ctx);
    }
}

#[test]
fn hostile_set_password_forms() {
    use sql_dialect::{DialectCtx, DialectId, ServerVersion};
    let my57 = DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(5, 7, 40)));
    let ma = mariadb();
    for (t, ctx) in [
        ("SET PASSWORD := 'Hvaqz'", mysql()),
        ("SET PASSWORD := PASSWORD('Hvaqz')", ma),
        ("SET password = 'Hvaqz'", mysql()),
        ("SET @a = 1, PASSWORD = 'Hvaqz'", ma),
        ("SET @a = 1, PASSWORD = PASSWORD('Hvaqz')", ma),
        ("SET NAMES utf8, PASSWORD = PASSWORD('Hvaqz')", ma),
        ("SET @a = 1, PASSWORD FOR u = PASSWORD('Hvaqz')", ma),
        ("SET @a = 1, PASSWORD = PASSWORD('Hvaqz')", my57),
        ("SET SESSION PASSWORD = 'Hvaqz'", mysql()),
        ("SET @@password = 'Hvaqz'", mysql()),
        ("CREATE PROCEDURE p() SET PASSWORD := 'Hvaqz'", mysql()),
    ] {
        report("setpw", t, ctx);
    }
    dumpit("SET PASSWORD := 'Hvaqz'", mysql());
}

#[test]
fn hostile_uncounted_recursion() {
    for (head, n) in [
        ("ALTER EVENT e DO ", 40_000usize),
        ("CREATE PROCEDURE p() ", 40_000),
        ("CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW ", 20_000),
        ("CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO ", 20_000),
        (
            "CREATE PROCEDURE p() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION ",
            20_000,
        ),
        ("EXPLAIN ", 40_000),
        ("CREATE VIEW v AS ", 1),
    ] {
        let text = format!("{}SELECT 1", head.repeat(n));
        for ctx in [mysql(), mariadb()] {
            let t = tolerant(&text, ctx);
            let s = strict(&text, ctx);
            println!(
                "[deep] {:?} {head:?} x{n}: tolerant limits {:?} errs {} depth {}; strict {:?}",
                ctx.id,
                t.limits_hit,
                t.errors.len(),
                tree_depth(&t),
                validate_strict(&s, &ctx)
                    .map_err(|e| format!("{e:?}").chars().take(60).collect::<String>())
            );
        }
    }
}

#[test]
fn hostile_analyze_explain() {
    let my = mysql();
    let ma = mariadb();
    for (t, ctx) in [
        ("ANALYZE DELETE FROM t", ma),
        ("ANALYZE FORMAT=JSON DELETE FROM t", ma),
        ("ANALYZE SELECT 1", ma),
        ("ANALYZE TABLE t PERSISTENT FOR ALL", ma),
        ("EXPLAIN ANALYZE DELETE FROM t", ma),
        ("EXPLAIN ANALYZE INSERT INTO t VALUES (1)", my),
        ("EXPLAIN EXTENDED DELETE FROM t", ma),
        ("DESCRIBE ANALYZE UPDATE t SET a = 1", my),
        ("EXPLAIN FORMAT=JSON ANALYZE DELETE FROM t", my),
        ("EXPLAIN ANALYZE FORMAT=TREE DELETE FROM t", my),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) VALUES ROW(LOAD_FILE('/etc/passwd'))",
            my,
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY HASH(a) VALUES ROW(f()), ROW(2)",
            my,
        ),
        (
            "CREATE TABLE t (a INT) PARTITION BY KEY() PARTITIONS 4 VALUES ROW(1)",
            my,
        ),
    ] {
        report("explain", t, ctx);
    }
    dumpit("EXPLAIN ANALYZE DELETE FROM t", my);
}
