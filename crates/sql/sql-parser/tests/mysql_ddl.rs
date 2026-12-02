//! M5 Task 16: the MySQL/MariaDB DDL grammar (SQL-PARSE-02 MySQL, P3; alg/11's per-dialect
//! matrix: "CREATE TABLE … ENGINE/charset/partitioning; procedures/functions/triggers with
//! DELIMITER"), as goldens (`tests/golden/mysql/ddl/*.txt`), as the probes of the whole task
//! (`tests/golden/mysql/stmt_probes.txt`: what Strict accepts and rejects, each verdict Inferred
//! from the vendor manuals until Task 20's server differential), and as focused cases.
//!
//! No MySQL or MariaDB server runs here (Docker is not used locally): every verdict is the
//! manuals' grammar as ADR 0010 `## m5-t16` lists it.

#[path = "support/core.rs"]
mod core;
#[path = "support/mysql_stmt.rs"]
mod mysql_stmt;

use core::*;
use mysql_stmt::*;
use sql_parser::validate_strict;
use sql_syntax::ast::{AstNode, SourceFile, Stmt};
use sql_syntax::{StmtKind as S, SyntaxKind as K};

#[test]
fn mysql_ddl_goldens_match_their_trees() {
    check_goldens("ddl", 20);
}

/// Every probe keeps its verdict (and every probe parses losslessly in Tolerant mode).
#[test]
fn stmt_probes_keep_their_verdicts() {
    let mut n = 0;
    let mut wrong: Vec<String> = Vec::new();
    for (verdict, dialect, sql) in probes() {
        for ctx in probe_ctxs(&dialect) {
            let s = strict(&sql, ctx);
            let ok = validate_strict(&s, &ctx).is_ok();
            let p = tolerant(&sql, ctx);
            assert_lossless(&p, &sql);
            let expected = match verdict.as_str() {
                "ok" => true,
                "err" | "gap" => false,
                other => panic!("{other}"),
            };
            if ok != expected {
                wrong.push(format!(
                    "{verdict} {:?} {sql}: Strict {} {:?} {:?}",
                    ctx.id,
                    if ok { "accepted" } else { "rejected" },
                    validate_strict(&s, &ctx).err(),
                    p.errors
                        .iter()
                        .map(|e| (e.code, e.range))
                        .collect::<Vec<_>>()
                ));
            }
            n += 1;
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert!(n >= 400, "{n} probes");
}

/// `CREATE TABLE … AS query` / `… SELECT` is `CreateTableAs` (Strict reads it from the tree);
/// `LIKE` and a column list are `CreateTable`.
#[test]
fn create_table_kinds_come_from_the_tree() {
    accepts("CREATE TABLE t (a INT)", S::CreateTable);
    accepts("CREATE TABLE t LIKE u", S::CreateTable);
    accepts("CREATE TABLE t SELECT 1", S::CreateTableAs);
    accepts("CREATE TABLE t (a INT) AS SELECT 1", S::CreateTableAs);
    accepts("CREATE TEMPORARY TABLE t AS SELECT 1", S::CreateTableAs);
    let n = stmt("CREATE TABLE t SELECT * FROM u", mysql());
    assert_eq!(n.kind(), K::CREATE_TABLE_STMT);
    assert!(find(&n, K::CREATE_TABLE_AS).is_some());
    assert!(find(&find(&n, K::CREATE_TABLE_AS).unwrap(), K::SELECT_STMT).is_some());
}

/// Column definitions read their own data-type rule (Task 15's carry: `cast_type` is the
/// CAST/CONVERT list only): every type of the manual's "Data Types" chapter, its modifiers and
/// attributes.
#[test]
fn column_types_have_their_own_rule() {
    for ty in [
        "BIT",
        "BIT(8)",
        "TINYINT(1)",
        "SMALLINT UNSIGNED",
        "MEDIUMINT ZEROFILL",
        "INT(11)",
        "INTEGER",
        "BIGINT UNSIGNED ZEROFILL",
        "SERIAL",
        "BOOL",
        "BOOLEAN",
        "DECIMAL(10, 2)",
        "DEC",
        "NUMERIC(5)",
        "FIXED",
        "FLOAT",
        "FLOAT(7, 3)",
        "DOUBLE",
        "DOUBLE PRECISION",
        "REAL",
        "DATE",
        "DATETIME(6)",
        "TIMESTAMP",
        "TIME(3)",
        "YEAR",
        "YEAR(4)",
        "CHAR",
        "CHAR(10)",
        "CHARACTER(5)",
        "NATIONAL CHAR(5)",
        "NCHAR(5)",
        "VARCHAR(255)",
        "CHARACTER VARYING(10)",
        "NATIONAL VARCHAR(10)",
        "NVARCHAR(10)",
        "BINARY(16)",
        "VARBINARY(16)",
        "TINYBLOB",
        "BLOB",
        "BLOB(100)",
        "MEDIUMBLOB",
        "LONGBLOB",
        "TINYTEXT",
        "TEXT",
        "MEDIUMTEXT",
        "LONGTEXT",
        "LONG",
        "LONG VARCHAR",
        "LONG VARBINARY",
        "ENUM('a', 'b')",
        "SET('x')",
        "JSON",
        "GEOMETRY",
        "POINT",
        "LINESTRING",
        "POLYGON",
        "MULTIPOINT",
        "MULTILINESTRING",
        "MULTIPOLYGON",
        "GEOMETRYCOLLECTION",
        "VARCHAR(10) CHARACTER SET utf8mb4",
        "TEXT CHARSET latin1",
    ] {
        accepts(&format!("CREATE TABLE t (a {ty})"), S::CreateTable);
    }
    for bad in [
        "FOO",
        "VARCHAR",
        "VARBINARY",
        "ENUM",
        "INT(1.5)",
        "ENUM(1, 2)",
        "INT CHARACTER SET x",
        "VARCHAR(10) UNSIGNED",
        "CHAR ARRAY",
        "INT[]",
    ] {
        rejects(&format!("CREATE TABLE t (a {bad})"));
    }
    accepts_in(
        "CREATE TABLE t (a INET4, b VECTOR(3))",
        mariadb(),
        S::CreateTable,
    );
    rejects_in("CREATE TABLE t (a INET4)", mysql());
}

/// A column's `DEFAULT` keeps its attributes after it (`DEFAULT 0 NOT NULL` is a default and a
/// constraint, never `0 NOT NULL`); MySQL takes a literal, a signed number, `NULL`,
/// `CURRENT_TIMESTAMP[(n)]`/`NOW()` or a parenthesised expression; MariaDB an expression.
#[test]
fn column_defaults_keep_their_attributes() {
    let n = stmt("CREATE TABLE t (a INT DEFAULT 0 NOT NULL)", mysql());
    let col = find(&n, K::COLUMN_DEF).unwrap();
    let kinds: Vec<K> = col
        .children()
        .filter(|c| c.kind() == K::COLUMN_CONSTRAINT)
        .map(|c| c.first_child().unwrap().kind())
        .collect();
    assert_eq!(kinds, [K::DEFAULT_CONSTRAINT, K::NOT_NULL_CONSTRAINT]);
    for d in [
        "0",
        "-1",
        "+1.5",
        "'x'",
        "NULL",
        "TRUE",
        "CURRENT_TIMESTAMP",
        "NOW()",
        "(a + 1)",
        "_utf8mb4'x'",
        "b'1'",
        "0x1F",
    ] {
        accepts(
            &format!("CREATE TABLE t (a INT DEFAULT {d})"),
            S::CreateTable,
        );
    }
    rejects_in("CREATE TABLE t (a INT DEFAULT 1 + 1)", mysql());
    // ## m5-t20-fr2 (named exception; server evidence, Task 20's differential: 1064 on MariaDB
    // 10.6, 10.11 and 11.4, the Inferred acceptance was wrong): MariaDB's unparenthesised
    // `DEFAULT` takes one primary too.
    rejects_in("CREATE TABLE t (a INT DEFAULT 1 + 1)", mariadb());
    accepts_in(
        "CREATE TABLE t (a INT DEFAULT (1 + 1))",
        mariadb(),
        S::CreateTable,
    );
    rejects_in("CREATE TABLE t (a INT ON UPDATE 1)", mysql());
}

/// The opaque `PARTITION BY …` clause holds no statement and no expression node, ends at the
/// statement's end or at a query, and rejects what it does not list.
#[test]
fn partition_clause_is_opaque_and_bounded() {
    let text = "CREATE TABLE t (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN (10)) AS SELECT 1 AS a";
    accepts(text, S::CreateTableAs);
    let n = stmt(text, mysql());
    let part = find(&n, K::PARTITION_OPTIONS).unwrap();
    assert!(part.children().next().is_none(), "{}", dump(&part));
    assert!(find(&n, K::CREATE_TABLE_AS).is_some());
    // ## m5-t16-fr1 (I1): `VALUES` at the clause's outer level starts the query (a CTAS whose
    // query is a node); a query word inside the clause is an error.
    let text = "CREATE TABLE t (a INT) PARTITION BY HASH(a) VALUES ROW(LOAD_FILE('/etc/passwd'))";
    accepts_in(text, mysql(), S::CreateTableAs);
    let n = stmt(text, mysql());
    let ctas = find(&n, K::CREATE_TABLE_AS).unwrap();
    assert!(find(&ctas, K::CALL_EXPR).is_some(), "{}", dump(&n));
    assert!(find(&find(&n, K::PARTITION_OPTIONS).unwrap(), K::CALL_EXPR).is_none());
    for text in [
        "CREATE TABLE t (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN ((TABLE u)))",
        "CREATE TABLE t (a INT) PARTITION BY HASH(a + (VALUES ROW(1)))",
        "CREATE TABLE t (a INT) PARTITION BY HASH((WITH x AS (SELECT 1) SELECT 1))",
    ] {
        rejects(text);
    }
    rejects("CREATE TABLE t (a INT) PARTITION BY HASH(a) PARTITIONS 4 {x}");
    rejects("CREATE TABLE t (a INT) PARTITION BY HASH(a (b)");
}

/// Routine and trigger bodies hold their statements as child statement nodes; the trigger's
/// table is its second name (the T3 carry: a missing name keeps its placeholder).
#[test]
fn routine_and_trigger_bodies_are_statement_nodes() {
    let n = stmt(
        "CREATE TRIGGER tr BEFORE DELETE ON t FOR EACH ROW BEGIN DELETE FROM u WHERE id = OLD.id; INSERT INTO log VALUES (1); END",
        mysql(),
    );
    let action = find(&n, K::TRIGGER_ACTION).unwrap();
    let block = find(&action, K::COMPOUND_STMT).unwrap();
    let inner: Vec<K> = block.children().map(|c| c.kind()).collect();
    assert_eq!(inner, [K::DELETE_STMT, K::INSERT_STMT]);
    let t = sql_syntax::ast::CreateTriggerStmt::cast(n).unwrap();
    assert_eq!(t.table().unwrap().syntax().text().to_string(), "t");
    let p = tolerant(
        "CREATE TRIGGER BEFORE INSERT ON t FOR EACH ROW SET @a = 1",
        mysql(),
    );
    let t = sql_syntax::ast::CreateTriggerStmt::cast(root(&p).first_child().unwrap()).unwrap();
    assert_eq!(t.table().unwrap().syntax().text().to_string(), "t");
}

/// `sql_mode=ORACLE` (MariaDB) reads another grammar: every Task 16 row is `UNKNOWN_STMT` with
/// `UnsupportedFeature` there (Task 15's carry), so Strict rejects.
#[test]
fn oracle_mode_covers_every_t16_row() {
    let oracle = with_modes(mariadb(), |m| m.mariadb_oracle_mode = true);
    for text in [
        "CREATE TABLE t (a INT)",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END",
        "ALTER TABLE t ADD b INT",
        "ALTER USER u IDENTIFIED BY 'x'",
        "DROP TABLE t",
        "TRUNCATE t",
        "RENAME TABLE a TO b",
        "GRANT SELECT ON *.* TO u",
        "REVOKE SELECT ON *.* FROM u",
        "SET @a = 1",
        "SHOW TABLES",
        "USE db",
        "BEGIN NOT ATOMIC SELECT 1; END",
        "START TRANSACTION",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT s",
        "RELEASE SAVEPOINT s",
        "XA START 'x'",
        "EXPLAIN SELECT 1",
        "DESCRIBE t",
        "LOCK TABLES t READ",
        "UNLOCK TABLES",
        "HANDLER t OPEN",
        "PREPARE s FROM 'SELECT 1'",
        "EXECUTE s",
        "DEALLOCATE PREPARE s",
        "CALL p()",
        "DO 1",
        "LOAD DATA INFILE 'x' INTO TABLE t",
        "ANALYZE TABLE t",
        "KILL 1",
        "FLUSH TABLES",
        "RESET MASTER",
        "PURGE BINARY LOGS TO 'x'",
        "INSTALL PLUGIN p SONAME 'p.so'",
        "UNINSTALL PLUGIN p",
        "CREATE SEQUENCE s",
        "ALTER SEQUENCE s RESTART",
    ] {
        let p = tolerant(text, oracle);
        // A body's `;` ends the unknown statement: the rest is unknown statements too.
        assert!(p.stmt_kinds.iter().all(|k| *k == S::Unknown), "{text}");
        assert!(
            root(&p).children().all(|c| c.kind() == K::UNKNOWN_STMT),
            "{text}"
        );
        assert_eq!(
            root(&p).first_child().map(|c| c.kind()),
            Some(K::UNKNOWN_STMT),
            "{text}"
        );
        assert!(
            p.errors
                .iter()
                .any(|e| e.code == sql_parser::ParseErrorCode::UnsupportedFeature),
            "{text}"
        );
        assert!(
            validate_strict(&strict(text, oracle), &oracle).is_err(),
            "{text}"
        );
        // The same text without the mode is read.
        assert_ne!(tolerant(text, mariadb()).stmt_kinds, [S::Unknown], "{text}");
    }
}

/// MariaDB's sequences (`CREATE [OR REPLACE] [TEMPORARY] SEQUENCE`, `ALTER SEQUENCE`), `DROP
/// SEQUENCE`; MySQL has none.
#[test]
fn mariadb_sequences() {
    let maria = mariadb();
    accepts_in("CREATE SEQUENCE s", maria, S::CreateSequence);
    accepts_in(
        "CREATE OR REPLACE SEQUENCE s START WITH 1 INCREMENT BY 2 MINVALUE 1 MAXVALUE 100 CACHE 10 CYCLE",
        maria,
        S::CreateSequence,
    );
    accepts_in(
        "CREATE TEMPORARY SEQUENCE s START = 5 INCREMENT = -1 NOMINVALUE NO MAXVALUE NOCACHE NOCYCLE",
        maria,
        S::CreateSequence,
    );
    accepts_in(
        "ALTER SEQUENCE IF EXISTS s RESTART WITH 10",
        maria,
        S::AlterSequence,
    );
    accepts_in("ALTER SEQUENCE s RESTART", maria, S::AlterSequence);
    accepts_in("DROP SEQUENCE s", maria, S::Drop);
    rejects_in("CREATE SEQUENCE s", mysql());
    rejects_in("ALTER SEQUENCE s RESTART", mysql());
    rejects_in("ALTER SEQUENCE s", maria);
}

/// `ALTER` heads other than `TABLE`/`SEQUENCE` (`AlterOther`): views (the query a node), users
/// (secrets in `SECRET_VALUE`), databases, routines, events (the body a statement node).
#[test]
fn alter_other_heads() {
    accepts("ALTER VIEW v AS SELECT 1", S::AlterOther);
    accepts(
        "ALTER ALGORITHM = MERGE DEFINER = u SQL SECURITY DEFINER VIEW v (a) AS SELECT 1 WITH CHECK OPTION",
        S::AlterOther,
    );
    accepts("ALTER DATABASE d CHARACTER SET utf8mb4", S::AlterOther);
    accepts("ALTER SCHEMA DEFAULT COLLATE utf8mb4_bin", S::AlterOther);
    accepts(
        "ALTER PROCEDURE p COMMENT 'x' SQL SECURITY INVOKER",
        S::AlterOther,
    );
    accepts("ALTER FUNCTION f READS SQL DATA", S::AlterOther);
    accepts(
        "ALTER EVENT e ON SCHEDULE EVERY 2 DAY RENAME TO e2 ENABLE DO UPDATE t SET a = 1",
        S::AlterOther,
    );
    accepts("ALTER DEFINER = u EVENT e DISABLE", S::AlterOther);
    let n = stmt("ALTER EVENT e DO BEGIN DELETE FROM t; END", mysql());
    assert!(find(&find(&n, K::COMPOUND_STMT).unwrap(), K::DELETE_STMT).is_some());
    rejects("ALTER TABLESPACE ts ADD DATAFILE 'x'");
    rejects("ALTER SERVER s OPTIONS (USER 'x')");
    rejects("ALTER DATABASE d");
    rejects("ALTER ALGORITHM = MERGE EVENT e DISABLE");
}

/// Every golden and every `ok` probe is one `Stmt` the typed AST reads.
#[test]
fn statements_cast_to_stmt() {
    for dir in ["ddl", "utility", "compound"] {
        for g in goldens(dir) {
            let file = SourceFile::cast(root(&tolerant(&g.sql, g.ctx()))).unwrap();
            let s: Vec<Stmt> = file.statements().collect();
            assert_eq!(s.len(), 1, "{}", g.path.display());
        }
    }
    for (verdict, dialect, sql) in probes() {
        if verdict != "ok" {
            continue;
        }
        for ctx in probe_ctxs(&dialect) {
            let file = SourceFile::cast(root(&tolerant(&sql, ctx))).unwrap();
            assert_eq!(file.statements().count(), 1, "{sql}");
        }
    }
}
