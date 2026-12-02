//! Throwaway hostile review test (M5 Task 14b). Not for commit.
//!
//! ## m5-t14b-fr1: adopted by Task 14b's fix round (rustfmt and four clippy fixes: a range
//! pattern, a type alias, two collapsed `if let`s; nothing else changed).
//!
//! For every generated/mutated DDL or utility statement Strict accepts:
//! 1. libpg_query parses it, its top node pairs with our kind in pg_supported_kinds.toml;
//! 2. the multiset of every non-SELECT statement node at ANY depth (CTE bodies, EXPLAIN /
//!    PREPARE / COPY / CTAS / view / cursor / schema-element children, children of children)
//!    is the same in both trees (no hidden statement either way);
//! 3. libpg_query's tree holds no `SELECT … INTO` (into_clause) anywhere;
//! 4. a top-level EXPLAIN's option names (normalised) equal libpg_query's DefElem names;
//! 5. a top-level COPY's is_from / is_program equal ours.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use sql_dialect::{DialectCtx, DialectId};
use sql_oracle_pg::tree::{parse_tree, pb};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::{StmtKind, SyntaxKind as K, SyntaxNode};

struct R(u64);
impl R {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn n(&mut self, k: usize) -> usize {
        (self.next() % k as u64) as usize
    }
    fn p(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.n(xs.len())]
    }
}

fn name(r: &mut R) -> String {
    r.pick(&[
        "t",
        "s.t",
        "\"T\"",
        "\"x;y\"",
        "data",
        "program",
        "stdin",
        "analyze",
        "to",
        "\"select\"",
        "u",
        "public.u",
        "value",
        "name",
        "\"a\"\"b\"",
        "cursor",
        "execute",
        "do",
        "call",
        "next",
    ])
    .to_string()
}

fn q(r: &mut R) -> String {
    r.pick(&[
        "SELECT 1",
        "SELECT * FROM t",
        "VALUES (1)",
        "TABLE t",
        "(SELECT 1)",
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        "WITH d AS (INSERT INTO t VALUES (1) RETURNING a) SELECT a FROM d",
        "WITH d AS (UPDATE t SET a = 1 RETURNING *) SELECT 1",
        "WITH d AS (MERGE INTO t USING u ON true WHEN MATCHED THEN DELETE RETURNING 1) SELECT 1",
        "SELECT * INTO z FROM t",
        "SELECT * FROM (WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d) s",
        "SELECT (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
        "SELECT 1 UNION SELECT 2",
        "WITH RECURSIVE r AS (SELECT 1) SELECT * FROM r",
        "WITH a AS (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1) SELECT 1",
        "(WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
        "SELECT f() FROM t WHERE a IN (SELECT b FROM u)",
        "SELECT 1 /* ; DELETE FROM t */",
        "SELECT $$ ; DELETE FROM t ; $$",
    ])
    .to_string()
}

fn dml(r: &mut R) -> String {
    r.pick(&[
        "DELETE FROM t",
        "INSERT INTO t VALUES (1)",
        "UPDATE t SET a = 1",
        "MERGE INTO t USING u ON true WHEN MATCHED THEN DELETE",
        "WITH d AS (DELETE FROM t RETURNING *) INSERT INTO u SELECT * FROM d",
        "INSERT INTO t SELECT 1 RETURNING *",
        "DELETE FROM t RETURNING *",
        "WITH d AS (UPDATE t SET a = 2 RETURNING a) DELETE FROM u WHERE a IN (SELECT a FROM d)",
        "INSERT INTO t (WITH d AS (DELETE FROM u RETURNING 1) SELECT 1)",
    ])
    .to_string()
}

fn qd(r: &mut R) -> String {
    if r.p(50) { q(r) } else { dml(r) }
}

fn explain_opts(r: &mut R) -> String {
    r.pick(&[
        "",
        "ANALYZE ",
        "ANALYSE ",
        "ANALYZE VERBOSE ",
        "VERBOSE ",
        "VERBOSE ANALYZE ",
        "(ANALYZE) ",
        "(ANALYZE false) ",
        "(ANALYZE off) ",
        "(analyze 0) ",
        "(ANALYZE 'off') ",
        "(\"analyze\") ",
        "(\"ANALYZE\") ",
        "(\"analyse\") ",
        "(U&\"analyz\\0065\") ",
        "(ANALYZE, FORMAT json) ",
        "(FORMAT json, ANALYSE on) ",
        "(costs off, analyze) ",
        "(ANALYZE true, ANALYZE false) ",
        "(ANALYZE yes) ",
        "(ANALYZE 1.0) ",
        "(ANALYZE -1) ",
        "(analyze(1)) ",
        "(analyze default) ",
        "(analyze null) ",
        "(analyze \"on\") ",
        "(SETTINGS, WAL, BUFFERS) ",
        "() ",
        "(analyze,) ",
        "(analyze /* c */ true) ",
        "/* c */ ANALYZE -- c\n",
    ])
    .to_string()
}

fn copy_dest(r: &mut R, from: bool) -> String {
    let d = if from {
        r.pick(&[
            "STDIN",
            "'f'",
            "PROGRAM 'cat f'",
            "STDOUT",
            "PROGRAM $$x$$",
            "PROGRAM E'x'",
        ])
    } else {
        r.pick(&[
            "STDOUT",
            "'f'",
            "PROGRAM 'rm -rf x'",
            "STDIN",
            "PROGRAM",
            "program 'x'",
        ])
    };
    d.to_string()
}

fn copy_opts(r: &mut R) -> String {
    r.pick(&[
        "",
        " WITH (FORMAT csv)",
        " (FORMAT csv, HEADER)",
        " WITH CSV HEADER",
        " CSV",
        " (program 'x')",
        " (FORMAT 'csv')",
        " WITH (FREEZE)",
        " WHERE a > 1",
        " WHERE a IN (SELECT 1)",
        " WHERE a IN (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
    ])
    .to_string()
}

fn schema_elt(r: &mut R) -> String {
    match r.n(12) {
        0 => "CREATE TABLE t (a int)".into(),
        1 => format!("CREATE TABLE t AS {}", q(r)),
        2 => format!("CREATE VIEW v AS {}", q(r)),
        3 => "CREATE INDEX ON t (a)".into(),
        4 => "CREATE SEQUENCE q".into(),
        5 => "GRANT SELECT ON t TO r".into(),
        6 => dml(r),
        7 => "CREATE TRIGGER tr AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f()".into(),
        8 => "REVOKE SELECT ON t FROM r".into(),
        9 => "GRANT r TO u".into(),
        10 => format!("CREATE MATERIALIZED VIEW m AS {}", q(r)),
        _ => "CREATE TABLE t (a int DEFAULT f())".into(),
    }
}

fn stmt(r: &mut R, depth: u32) -> String {
    let sub = |r: &mut R| {
        if depth < 2 && r.p(30) {
            stmt(r, depth + 1)
        } else {
            qd(r)
        }
    };
    match r.n(46) {
        0..=2 => format!("EXPLAIN {}{}", explain_opts(r), sub(r)),
        3 => format!(
            "EXPLAIN {}{}",
            explain_opts(r),
            r.pick(&[
                "DECLARE c CURSOR FOR SELECT 1",
                "CREATE TABLE x AS SELECT 1",
                "CREATE MATERIALIZED VIEW m AS SELECT 1",
                "REFRESH MATERIALIZED VIEW m",
                "EXECUTE p",
                "EXECUTE p(1)",
                "CREATE TABLE x AS WITH d AS (DELETE FROM t RETURNING 1) SELECT 1",
                "CREATE TABLE x AS EXECUTE p",
                "DECLARE c CURSOR FOR WITH d AS (DELETE FROM t RETURNING 1) SELECT 1",
                "CALL p()",
                "DO 'x'",
                "COPY t TO STDOUT",
                "VACUUM t",
                "SELECT * INTO z FROM t",
                "CREATE VIEW v AS SELECT 1",
                "PREPARE p AS SELECT 1",
                "EXPLAIN SELECT 1",
                "CREATE TEMP TABLE x AS SELECT 1",
                "CREATE UNLOGGED TABLE IF NOT EXISTS x AS SELECT 1 WITH NO DATA",
            ])
        ),
        4 | 5 => format!(
            "PREPARE {} {}AS {}",
            name(r),
            r.pick(&["", "(int) ", "(int, text) ", "() "]),
            sub(r)
        ),
        6 | 7 => format!("COPY ({}) TO {}{}", sub(r), copy_dest(r, false), copy_opts(r)),
        8 => {
            let from = r.p(50);
            format!(
                "COPY {}{} {} {}{}",
                name(r),
                r.pick(&["", " (a, b)", " (\"x;y\")"]),
                if from { "FROM" } else { "TO" },
                copy_dest(r, from),
                copy_opts(r)
            )
        }
        9 | 10 => format!(
            "CREATE {}TABLE {}{} AS {}{}",
            r.pick(&["", "TEMP ", "UNLOGGED ", "GLOBAL TEMP "]),
            r.pick(&["", "IF NOT EXISTS "]),
            name(r),
            sub(r),
            r.pick(&["", " WITH DATA", " WITH NO DATA"])
        ),
        11 => format!(
            "CREATE {}{}VIEW {}{} AS {}{}",
            r.pick(&["", "OR REPLACE ", "TEMP "]),
            r.pick(&["", "RECURSIVE "]),
            name(r),
            r.pick(&["", " (a)"]),
            sub(r),
            r.pick(&["", " WITH CHECK OPTION", " WITH LOCAL CHECK OPTION"])
        ),
        12 => format!("CREATE MATERIALIZED VIEW {} AS {}", name(r), sub(r)),
        13 => format!(
            "DECLARE {} {}CURSOR {}FOR {}",
            name(r),
            r.pick(&["", "BINARY ", "SCROLL ", "NO SCROLL ", "INSENSITIVE "]),
            r.pick(&["", "WITH HOLD ", "WITHOUT HOLD "]),
            sub(r)
        ),
        14 | 15 => {
            let n = 1 + r.n(3);
            let elts: Vec<String> = (0..n).map(|_| schema_elt(r)).collect();
            format!(
                "CREATE SCHEMA {}{}",
                r.pick(&["s ", "AUTHORIZATION r ", "s AUTHORIZATION r ", "IF NOT EXISTS s "]),
                elts.join(" ")
            )
        }
        16 => format!(
            "DO {}{}",
            r.pick(&["", "LANGUAGE plpgsql ", "LANGUAGE sql "]),
            r.pick(&[
                "$$ BEGIN DELETE FROM t; END $$",
                "'DELETE FROM t'",
                "$x$ ; $$ ; DELETE FROM t; $x$",
                "E'\\'; DELETE FROM t; --'",
                "$$x$$ LANGUAGE plpgsql",
                "$$x$$ $$y$$",
            ])
        ),
        17 | 18 => format!(
            "CREATE {}{} {}(a int{}) {}{}",
            r.pick(&["", "OR REPLACE "]),
            r.pick(&["FUNCTION", "PROCEDURE"]),
            name(r),
            r.pick(&["", ", OUT b text", " DEFAULT (SELECT 1)", " = 1"]),
            r.pick(&["", "RETURNS int ", "RETURNS TABLE (x int) ", "RETURNS SETOF t "]),
            r.pick(&[
                "AS $$ DELETE FROM t; SELECT 1 $$ LANGUAGE sql",
                "LANGUAGE sql BEGIN ATOMIC DELETE FROM t; END",
                "RETURN (SELECT 1)",
                "RETURN (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
                "LANGUAGE sql RETURN 1",
                "AS 'x' SECURITY DEFINER SET search_path = a, b",
                "AS 'x', 'y' LANGUAGE c",
                "LANGUAGE plpgsql AS $f$ BEGIN EXECUTE 'DROP TABLE t'; END $f$",
                "AS $$x$$ AS $$y$$",
            ])
        ),
        19 => "CREATE RULE r AS ON INSERT TO t DO INSTEAD (DELETE FROM u; DELETE FROM v)".into(),
        20 => format!(
            "CREATE {}TRIGGER tr {} ON t {}{}EXECUTE {} f({})",
            r.pick(&["", "OR REPLACE ", "CONSTRAINT "]),
            r.pick(&["AFTER INSERT", "BEFORE UPDATE OF a, b", "INSTEAD OF DELETE", "AFTER TRUNCATE"]),
            r.pick(&["", "FROM u ", "DEFERRABLE INITIALLY DEFERRED "]),
            r.pick(&["", "FOR EACH ROW ", "FOR STATEMENT ", "FOR EACH ROW WHEN (NEW.a > 1) "]),
            r.pick(&["FUNCTION", "PROCEDURE"]),
            r.pick(&["", "'x'", "1, a", "(SELECT 1)"])
        ),
        21 | 22 => format!(
            "ALTER TABLE {}{} {}",
            r.pick(&["", "IF EXISTS ", "ONLY "]),
            name(r),
            r.pick(&[
                "ADD COLUMN c int DEFAULT f()",
                "ADD c int DEFAULT (SELECT 1)",
                "ALTER COLUMN a TYPE int USING (SELECT 1)",
                "ALTER a TYPE int USING a::int",
                "ALTER a SET DATA TYPE int USING f(a)",
                "ALTER a SET DEFAULT nextval('q')",
                "ADD CHECK (a > (SELECT 1)) NOT VALID",
                "ADD CONSTRAINT c FOREIGN KEY (a) REFERENCES u (b) ON DELETE CASCADE",
                "DROP COLUMN a CASCADE",
                "OWNER TO r",
                "RENAME TO x",
                "RENAME COLUMN a TO b",
                "SET SCHEMA s",
                "ENABLE TRIGGER ALL",
                "ADD COLUMN c int DEFAULT (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
                "ALTER a TYPE int USING (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
                "ADD COLUMN c int, DROP COLUMN d",
                "ALTER a DROP NOT NULL, OWNER TO r",
            ])
        ),
        23 | 24 => r
            .pick(&[
                "SET ROLE r",
                "SET SESSION AUTHORIZATION u",
                "SET LOCAL ROLE NONE",
                "SET role TO r",
                "SET role = 'r'",
                "SET SESSION ROLE r",
                "RESET ROLE",
                "RESET SESSION AUTHORIZATION",
                "SET search_path = a, b",
                "SET search_path TO DEFAULT",
                "SET x.y = on",
                "SET session_authorization = 'u'",
                "SET \"role\" = r",
                "SET TIME ZONE LOCAL",
                "SET TRANSACTION READ WRITE",
                "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE, READ ONLY",
                "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
                "SET CONSTRAINTS ALL DEFERRED",
                "SET a = (SELECT 1)",
                "SET a = f()",
                "SET a FROM CURRENT",
                "SHOW ALL",
                "SHOW role",
                "RESET ALL",
                "SET a TO 1, 2",
                "SET a = 1, b = 2",
            ])
            .to_string(),
        25 | 26 => r
            .pick(&[
                "GRANT ALL ON t TO PUBLIC",
                "GRANT r TO PUBLIC",
                "GRANT SELECT TO u",
                "GRANT ALL TO u",
                "REVOKE ALL ON t FROM PUBLIC",
                "REVOKE r FROM u",
                "REVOKE GRANT OPTION FOR SELECT ON t FROM u",
                "REVOKE ADMIN OPTION FOR r FROM u",
                "GRANT ALL ON ALL TABLES IN SCHEMA s TO u",
                "GRANT EXECUTE ON FUNCTION f TO u",
                "GRANT EXECUTE ON FUNCTION f(int) TO u",
                "GRANT r TO u WITH ADMIN OPTION",
                "GRANT pg_read_server_files TO u",
                "GRANT SELECT (a) ON t TO u",
                "GRANT CREATE ON SCHEMA s TO u WITH GRANT OPTION",
                "GRANT r, s TO u, PUBLIC",
                "GRANT ON t TO u",
                "GRANT USAGE ON LANGUAGE plpgsql TO u",
                "GRANT CONNECT ON DATABASE d TO u",
                "GRANT CURRENT_USER TO u",
                "REVOKE SELECT ON t FROM u CASCADE",
            ])
            .to_string(),
        27 => r
            .pick(&[
                "LOCK t IN ACCESS EXCLUSIVE MODE",
                "LOCK TABLE ONLY t, u * NOWAIT",
                "LOCK t IN SHARE ROW EXCLUSIVE MODE NOWAIT",
                "VACUUM FULL t",
                "VACUUM (FULL, ANALYZE) t (a)",
                "VACUUM FULL FREEZE VERBOSE ANALYZE t",
                "VACUUM",
                "ANALYZE t",
                "ANALYZE VERBOSE t (a, b)",
                "ANALYZE (SKIP_LOCKED) t",
                "REFRESH MATERIALIZED VIEW m",
                "REFRESH MATERIALIZED VIEW CONCURRENTLY m WITH NO DATA",
                "CALL p(1)",
                "CALL p((SELECT 1))",
                "CALL p((WITH d AS (DELETE FROM t RETURNING 1) SELECT 1))",
                "CALL s.p(a => 1)",
                "EXECUTE p(1)",
                "EXECUTE p((SELECT 1))",
                "EXECUTE p((WITH d AS (DELETE FROM t RETURNING 1) SELECT 1))",
                "DEALLOCATE ALL",
                "DEALLOCATE PREPARE p",
                "FETCH next",
                "FETCH FORWARD 5 FROM c",
                "MOVE ALL IN c",
                "CLOSE ALL",
                "LISTEN x",
                "UNLISTEN *",
                "NOTIFY x, 'y'",
                "DISCARD ALL",
                "TRUNCATE t CASCADE",
                "TRUNCATE ONLY t, u RESTART IDENTITY",
                "DROP TABLE t, u CASCADE",
                "DROP FUNCTION f(int), g",
                "DROP TRIGGER tr ON t",
                "COMMENT ON TABLE t IS 'x'",
                "COMMENT ON COLUMN t.a IS NULL",
                "BEGIN ISOLATION LEVEL SERIALIZABLE",
                "START TRANSACTION READ ONLY",
                "COMMIT AND CHAIN",
                "END",
                "ABORT",
                "ROLLBACK TO SAVEPOINT a",
                "ROLLBACK PREPARED 'x'",
                "COMMIT PREPARED 'x'",
                "PREPARE TRANSACTION 'x'",
                "SAVEPOINT a",
                "RELEASE a",
                "CHECKPOINT",
                "REINDEX TABLE t",
                "ALTER SEQUENCE q RESTART WITH 1",
                "ALTER SEQUENCE q OWNED BY t.a",
                "ALTER SEQUENCE q OWNER TO r",
                "ALTER VIEW v RENAME TO w",
                "ALTER VIEW v OWNER TO r",
                "ALTER SCHEMA s RENAME TO x",
                "ALTER INDEX i RENAME TO j",
                "ALTER TYPE e RENAME TO f",
                "ALTER DOMAIN d SET SCHEMA s",
                "ALTER MATERIALIZED VIEW m SET SCHEMA s",
                "ALTER TABLE t RENAME CONSTRAINT a TO b",
                "ALTER FUNCTION f() OWNER TO r",
                "ALTER SYSTEM SET a = 1",
            ])
            .to_string(),
        28 => r
            .pick(&[
                "CREATE INDEX CONCURRENTLY i ON t (a)",
                "CREATE UNIQUE INDEX ON ONLY t USING btree ((a + 1) DESC NULLS LAST) INCLUDE (b) WHERE a > (SELECT 1)",
                "CREATE INDEX i ON t (f(a))",
                "CREATE SEQUENCE IF NOT EXISTS q AS int INCREMENT BY 2 OWNED BY t.a",
                "CREATE TYPE e AS ENUM ('a', 'b')",
                "CREATE TYPE c AS (a int, b text COLLATE \"C\")",
                "CREATE TYPE r AS RANGE (subtype = int)",
                "CREATE DOMAIN d AS int CHECK (VALUE > (SELECT 1))",
                "CREATE EXTENSION IF NOT EXISTS x WITH SCHEMA s CASCADE",
                "CREATE POLICY p ON t AS RESTRICTIVE FOR ALL TO PUBLIC USING (a = (SELECT 1)) WITH CHECK (true)",
                "CREATE TABLE t (a int GENERATED ALWAYS AS (f(b)) STORED, b int DEFAULT f())",
                "CREATE TABLE t (LIKE u INCLUDING ALL) INHERITS (v) PARTITION BY RANGE (a)",
                "CREATE TABLE t PARTITION OF u FOR VALUES IN (1)",
                "CREATE TABLE t (a int) AS SELECT 1",
                "CREATE TABLE t (a int CHECK (a > (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)))",
                "CREATE ROLE r",
                "CREATE DATABASE d",
                "CREATE SUBSCRIPTION s CONNECTION 'x' PUBLICATION p",
                "CREATE OR REPLACE RULE r AS ON INSERT TO t DO NOTHING",
                "CREATE OR REPLACE AGGREGATE a (int) (sfunc = f, stype = int)",
                "CREATE TABLE t (a int) WITH (fillfactor = 70) ON COMMIT DROP TABLESPACE x",
            ])
            .to_string(),
        29 => sub(r),
        30 => r
            .pick(&[
                "CREATE TABLE t (a int, CHECK (a > 0) DEFERRABLE)",
                "CREATE TABLE t (a int, CHECK (a > 0) INITIALLY DEFERRED)",
                "ALTER TABLE t ADD CHECK (a > 0) NOT DEFERRABLE",
                "CREATE TABLE t (a int, UNIQUE (a) NOT ENFORCED)",
                "CREATE TABLE t (a int, PRIMARY KEY (a) ENFORCED)",
                "CREATE TABLE t (a int, UNIQUE (a) NO INHERIT)",
                "CREATE TABLE t (a int, FOREIGN KEY (a) REFERENCES u NO INHERIT)",
                "CREATE TABLE t (a int, FOREIGN KEY (a) REFERENCES u NOT ENFORCED)",
                "CREATE TABLE t (a int, CHECK (a > 0) NOT ENFORCED NO INHERIT)",
                "CREATE TABLE t (a int, CHECK (a > 0) ENFORCED NOT ENFORCED)",
                "CREATE TABLE t (a int, CHECK (a > 0) NO INHERIT NO INHERIT)",
                "ALTER TABLE t ADD UNIQUE (a) NOT VALID",
                "ALTER TABLE t ADD CHECK (a > 0) NOT VALID NOT VALID",
                "CREATE TABLE t (a int REFERENCES u NOT ENFORCED)",
                "CREATE TABLE t (a int UNIQUE NOT ENFORCED)",
                "CREATE TABLE t (a int CHECK (a > 0) DEFERRABLE)",
                "CREATE TABLE t (a int) WITH OIDS",
                "CREATE TABLE t (a int) WITHOUT OIDS",
                "SET TIME ZONE INTERVAL '1' DAY",
                "SET TIME ZONE INTERVAL '1' HOUR TO MINUTE",
                "SET TIME ZONE INTERVAL(3) '1'",
                "CREATE FUNCTION f(INOUT a int) RETURNS TABLE (x int) AS 'x'",
                "CREATE FUNCTION f(a int) RETURNS TABLE (x int) AS 'x'",
                "CREATE FUNCTION f(a int, VARIADIC b int[]) RETURNS TABLE (x int) AS 'x'",
                "CREATE FUNCTION f(OUT a int) RETURNS SETOF record AS 'x'",
                "CREATE RECURSIVE VIEW v (a) AS SELECT 1",
                "CREATE RECURSIVE VIEW v AS SELECT 1",
                "CREATE RECURSIVE VIEW v (a) WITH (security_barrier) AS SELECT 1",
                "CREATE VIEW v WITH (check_option = local) AS SELECT 1 WITH CHECK OPTION",
                "CREATE TRIGGER tr AFTER INSERT ON t REFERENCING NEW TABLE AS n NEW TABLE AS m FOR EACH STATEMENT EXECUTE FUNCTION f()",
                "CREATE CONSTRAINT TRIGGER tr AFTER INSERT ON t NOT DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION f()",
                "CREATE CONSTRAINT TRIGGER tr AFTER INSERT ON t DEFERRABLE DEFERRABLE FOR EACH ROW EXECUTE FUNCTION f()",
                "CREATE CONSTRAINT TRIGGER tr AFTER INSERT ON t INITIALLY IMMEDIATE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION f()",
                "CREATE CONSTRAINT TRIGGER tr AFTER INSERT ON t NOT VALID FOR EACH ROW EXECUTE FUNCTION f()",
                "CREATE TRIGGER tr AFTER UPDATE OF a OR UPDATE ON t EXECUTE FUNCTION f()",
                "CREATE TRIGGER tr AFTER UPDATE OR DELETE OR UPDATE OF a ON t EXECUTE FUNCTION f()",
                "CREATE TABLE t (a int GENERATED ALWAYS AS (1) VIRTUAL)",
                "CREATE TABLE t (a int GENERATED ALWAYS AS IDENTITY GENERATED BY DEFAULT AS IDENTITY)",
                "CREATE TABLE t (a int DEFAULT 1 DEFAULT 2)",
                "CREATE TABLE t (a int COLLATE \"C\" COLLATE \"C\")",
                "CREATE TABLE t (a int NOT NULL NOT NULL)",
                "CREATE DOMAIN d int NOT NULL NULL",
                "CREATE DOMAIN d int CHECK (VALUE > 0) NOT VALID",
                "CREATE DOMAIN d int CHECK (VALUE > 0) NO INHERIT",
                "CREATE DOMAIN d int CONSTRAINT c DEFAULT 1",
                "CREATE SEQUENCE q NO CYCLE CYCLE",
                "CREATE INDEX i ON t (a) WHERE a > 0 WHERE b > 0",
                "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY, READ WRITE",
                "SET TRANSACTION SNAPSHOT 'x'",
                "COPY t (a) TO STDOUT (FORMAT csv) WHERE a > 0",
                "COPY t FROM STDIN WHERE a > 0 WHERE b > 0",
                "VACUUM ANALYZE FULL t",
                "ANALYZE VERBOSE VERBOSE t",
                "CREATE POLICY p ON t AS permissive FOR SELECT USING (true)",
                "CREATE POLICY p ON t FOR DELETE WITH CHECK (true)",
                "GRANT SELECT ON t TO u GRANTED BY v",
                "REVOKE r FROM u GRANTED BY v",
                "GRANT r TO u WITH INHERIT TRUE",
                "GRANT ALL PRIVILEGES (a) ON t TO u",
                "GRANT SELECT (a), UPDATE ON t TO u",
                "GRANT SELECT ON TABLE t, SEQUENCE q TO u",
                "GRANT SELECT ON SEQUENCE q TO u",
                "CREATE TABLE t (a int) PARTITION BY HASH (a) PARTITION BY LIST (a)",
                "CREATE TABLE t (a int) INHERITS (u) INHERITS (v)",
                "CREATE TEMP TABLE t AS SELECT 1 ON COMMIT DELETE ROWS",
                "CREATE TABLE t (a, b) AS SELECT 1, 2",
                "CREATE TABLE t (a int, b) AS SELECT 1, 2",
                "CREATE MATERIALIZED VIEW m (a) WITH (fillfactor = 10) AS SELECT 1 WITH NO DATA",
                "CREATE MATERIALIZED VIEW IF NOT EXISTS m AS SELECT 1",
                "CREATE OR REPLACE MATERIALIZED VIEW m AS SELECT 1",
                "CREATE TEMP MATERIALIZED VIEW m AS SELECT 1",
                "DECLARE c CURSOR WITH HOLD WITHOUT HOLD FOR SELECT 1",
                "DECLARE c SCROLL NO SCROLL CURSOR FOR SELECT 1",
                "DECLARE c BINARY BINARY CURSOR FOR SELECT 1",
                "FETCH ABSOLUTE -1 FROM c",
                "FETCH BACKWARD ALL c",
                "FETCH RELATIVE c",
                "MOVE PRIOR",
                "LOCK t IN ROW EXCLUSIVE MODE IN SHARE MODE",
                "EXPLAIN ANALYZE ANALYZE SELECT 1",
                "EXPLAIN VERBOSE VERBOSE SELECT 1",
                "EXPLAIN (ANALYZE) ANALYZE SELECT 1",
                "PREPARE p (int) (text) AS SELECT 1",
                "EXECUTE p (1) (2)",
                "COMMENT ON FUNCTION f IS 'x'",
                "COMMENT ON TRIGGER tr ON t IS 'x'",
                "DROP INDEX CONCURRENTLY i, j",
                "DROP SCHEMA s, u CASCADE",
                "DROP EXTENSION a, b",
                "DROP TYPE IF EXISTS a, b RESTRICT",
                "TRUNCATE TABLE ONLY t * CONTINUE IDENTITY",
                "TRUNCATE t *",
                "ALTER TABLE t ADD COLUMN IF NOT EXISTS a int, ADD COLUMN a int",
                "ALTER TABLE t ALTER a TYPE int COLLATE \"C\" USING a",
                "ALTER TABLE t ALTER COLUMN a SET NOT NULL NOT VALID",
                "ALTER TABLE t DROP CONSTRAINT IF EXISTS c RESTRICT",
                "ALTER TABLE t * RENAME TO u",
                "ALTER TABLE ONLY t RENAME COLUMN a TO b",
                "ALTER TABLE IF EXISTS ONLY t * OWNER TO CURRENT_USER",
                "ALTER TABLE t OWNER TO PUBLIC",
                "ALTER SEQUENCE q RENAME TO r",
                "ALTER SEQUENCE IF EXISTS q SET SCHEMA s",
                "ALTER VIEW v RENAME COLUMN a TO b",
                "ALTER MATERIALIZED VIEW m RENAME CONSTRAINT a TO b",
                "ALTER INDEX i RENAME COLUMN a TO b",
                "ALTER TYPE e SET SCHEMA s",
                "ALTER TYPE e RENAME ATTRIBUTE a TO b",
                "ALTER DOMAIN d RENAME CONSTRAINT a TO b",
                "ALTER SCHEMA s SET SCHEMA u",
                "ALTER INDEX i SET SCHEMA s",
            ])
            .to_string(),
        _ if depth > 0 => qd(r),
        _ => {
            // Mixtures: a random head followed by another statement's text.
            let a = stmt(r, depth.max(1));
            let b = stmt(r, depth.max(1));
            let cut = a.len().min(1 + r.n(a.len().max(1)));
            let cut = (0..=cut).rev().find(|&i| a.is_char_boundary(i)).unwrap_or(0);
            format!("{} {}", &a[..cut], b)
        }
    }
}

/// Token-level mutation (whitespace-separated).
fn mutate(r: &mut R, s: &str) -> String {
    let mut toks: Vec<String> = s.split(' ').map(str::to_string).collect();
    let words = [
        "ANALYZE",
        "VERBOSE",
        "(",
        ")",
        ",",
        "AS",
        "WITH",
        "DELETE",
        "FROM",
        "TO",
        "PROGRAM",
        "ONLY",
        "*",
        "TABLE",
        "CREATE",
        "SELECT",
        "INTO",
        "ON",
        "PUBLIC",
        "ALL",
        "OR",
        "REPLACE",
        "TEMP",
        "RETURNING",
        "1",
        "t",
        "NOT",
        "DATA",
        "NO",
        "EXECUTE",
        "FUNCTION",
        "VIEW",
        "MATERIALIZED",
        "CONCURRENTLY",
        "CASCADE",
        "USING",
        "DEFAULT",
        "SET",
        "ROLE",
        "AND",
        "CHAIN",
        "BEGIN",
        "ATOMIC",
        "END",
        "LOCAL",
        "SESSION",
        "CHECK",
        "OPTION",
        "GRANT",
        "ADMIN",
        "IF",
        "EXISTS",
        "ANALYSE",
        "FORMAT",
        "STDIN",
        "STDOUT",
        "BINARY",
        "CSV",
        "HEADER",
        "NOWAIT",
        "MODE",
        "SCROLL",
        "WITHOUT",
        "PREPARE",
        "DECLARE",
        "COPY",
        "EXPLAIN",
        "TRIGGER",
        "EACH",
        "ROW",
        "STATEMENT",
        "WHEN",
        "REFERENCING",
        "INCLUDING",
        "LIKE",
        "INHERITS",
        "PARTITION",
        "BY",
        "RANGE",
        "GENERATED",
        "ALWAYS",
        "STORED",
        "IDENTITY",
        "PRIMARY",
        "KEY",
        "UNIQUE",
        "REFERENCES",
        "DEFERRABLE",
        "INITIALLY",
        "DEFERRED",
        "VALID",
        "ENFORCED",
        "INHERIT",
        "COLLATE",
        "\"C\"",
        "SCHEMA",
        "AUTHORIZATION",
        "SEQUENCE",
        "INDEX",
        "TYPE",
        "ENUM",
        "DOMAIN",
        "POLICY",
        "EXTENSION",
        "INSERT",
        "UPDATE",
        "MERGE",
        "VALUES",
        "RECURSIVE",
        "/*x*/",
        "\"q\"",
        "$$a$$",
        "'s'",
        ";",
        "INSTEAD",
        "DO",
        "RULE",
        "CURSOR",
        "HOLD",
        "FOR",
    ];
    for _ in 0..1 + r.n(3) {
        if toks.is_empty() {
            break;
        }
        let i = r.n(toks.len());
        match r.n(4) {
            0 => {
                toks.remove(i);
            }
            1 => {
                let w = r.pick(&words).to_string();
                toks.insert(i, w);
            }
            2 => {
                let j = r.n(toks.len());
                toks.swap(i, j);
            }
            _ => {
                let w = toks[i].clone();
                toks.insert(i, w);
            }
        }
    }
    toks.join(" ")
}

type KindTable = (BTreeSet<(String, String)>, BTreeMap<String, Vec<String>>);

fn kind_table() -> KindTable {
    #[derive(serde::Deserialize)]
    struct Row {
        node: String,
        kinds: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct Table {
        supported: Vec<Row>,
        also_accepted: Vec<Row>,
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sql-testkit/corpus/differential/pg_supported_kinds.toml");
    let table: Table = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut pairs = BTreeSet::new();
    let mut by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in table.supported.iter().chain(&table.also_accepted) {
        for k in &row.kinds {
            pairs.insert((k.clone(), row.node.clone()));
            by_kind.entry(k.clone()).or_default().push(row.node.clone());
        }
    }
    (pairs, by_kind)
}

fn has_word(n: &SyntaxNode, w: &str) -> bool {
    n.children_with_tokens().any(|e| {
        e.as_token()
            .is_some_and(|t| t.kind() == K::WORD && t.text().eq_ignore_ascii_case(w))
    })
}

/// The libpg_query node our statement node stands for.
fn our_node_name(n: &SyntaxNode, by_kind: &BTreeMap<String, Vec<String>>) -> String {
    match n.kind() {
        K::CREATE_TABLE_STMT => {
            if n.children().any(|c| c.kind() == K::CREATE_TABLE_AS) {
                "CreateTableAsStmt".into()
            } else {
                "CreateStmt".into()
            }
        }
        K::CREATE_VIEW_STMT => {
            if has_word(n, "MATERIALIZED") {
                "CreateTableAsStmt".into()
            } else {
                "ViewStmt".into()
            }
        }
        K::GRANT_STMT | K::REVOKE_STMT => {
            if has_word(n, "ON") {
                "GrantStmt".into()
            } else {
                "GrantRoleStmt".into()
            }
        }
        K::CREATE_TYPE_STMT => {
            if has_word(n, "ENUM") {
                "CreateEnumStmt".into()
            } else {
                "CompositeTypeStmt".into()
            }
        }
        K::SET_STMT | K::RESET_STMT => "VariableSetStmt".into(),
        k => {
            let mut names: BTreeSet<String> = BTreeSet::new();
            for sk in StmtKind::ALL {
                if sk.node_kind() == k
                    && let Some(v) = by_kind.get(sk.name())
                {
                    names.extend(v.iter().cloned());
                }
            }
            if names.len() == 1 {
                names.into_iter().next().unwrap()
            } else {
                format!("?{k:?}:{names:?}")
            }
        }
    }
}

fn is_stmt(kind: K) -> bool {
    kind != K::UNKNOWN_STMT && StmtKind::ALL.iter().any(|k| k.node_kind() == kind)
}

fn norm_opt(t: &sql_syntax::SyntaxToken) -> String {
    match t.kind() {
        K::QUOTED_IDENT => {
            let s = t.text();
            s[1..s.len() - 1].replace("\"\"", "\"")
        }
        K::UNICODE_QUOTED_IDENT => format!("?unicode:{}", t.text()),
        _ => {
            let l = t.text().to_ascii_lowercase();
            if l == "analyse" { "analyze".into() } else { l }
        }
    }
}

struct Ours {
    kind: StmtKind,
    stmts: BTreeMap<String, usize>,
    explain_opts: Option<Vec<String>>,
    copy: Option<(bool, bool)>,
}

fn ours(sql: &str, by_kind: &BTreeMap<String, Vec<String>>) -> Option<Ours> {
    let ctx = DialectCtx::new(DialectId::Postgres, None);
    let p = parse_statement(sql, &ctx, ParseMode::Strict, Limits::STRICT);
    let kind = validate_strict(&p, &ctx).ok()?;
    let root = SyntaxNode::new_root(p.green.clone());
    let mut stmts = BTreeMap::new();
    for n in root.descendants().filter(|n| is_stmt(n.kind())) {
        if matches!(n.kind(), K::SELECT_STMT | K::VALUES_STMT | K::TABLE_STMT) {
            continue;
        }
        *stmts.entry(our_node_name(&n, by_kind)).or_insert(0) += 1;
    }
    let top = root.first_child()?;
    let explain_opts = (top.kind() == K::EXPLAIN_STMT).then(|| {
        let mut v = Vec::new();
        if let Some(opts) = top.children().find(|c| c.kind() == K::EXPLAIN_OPTIONS) {
            for c in opts.children() {
                match c.kind() {
                    K::EXPLAIN_FLAG => v.push(norm_opt(&c.first_token().unwrap())),
                    K::EXPLAIN_OPTION => {
                        let nm = c.children().find(|x| x.kind() == K::NAME).unwrap();
                        v.push(norm_opt(&nm.first_token().unwrap()));
                    }
                    _ => {}
                }
            }
        }
        v
    });
    let copy =
        (top.kind() == K::COPY_STMT).then(|| (has_word(&top, "FROM"), has_word(&top, "PROGRAM")));
    Some(Ours {
        kind,
        stmts,
        explain_opts,
        copy,
    })
}

struct Theirs {
    sub: Option<&'static str>,
    top: String,
    stmts: BTreeMap<String, usize>,
    into_clause: bool,
    explain_opts: Option<Vec<String>>,
    copy: Option<(bool, bool)>,
}

fn variant(node: &pb::Node) -> String {
    let text = format!("{:?}", node.node);
    let rest = text.strip_prefix("Some(").unwrap_or(&text);
    rest[..rest.find(['(', ' ']).unwrap_or(rest.len())].to_string()
}

fn theirs(sql: &str) -> Option<Theirs> {
    let tree = parse_tree(sql).ok()?;
    if tree.stmts.len() != 1 {
        return Some(Theirs {
            sub: None,
            top: format!("{} statements", tree.stmts.len()),
            stmts: BTreeMap::new(),
            into_clause: false,
            explain_opts: None,
            copy: None,
        });
    }
    let top = tree.stmts[0].stmt.as_ref()?;
    let text = format!("{tree:?}");
    let mut stmts = BTreeMap::new();
    for (at, m) in text.match_indices("node: Some(") {
        let rest = &text[at + m.len()..];
        let nm = &rest[..rest.find('(').unwrap_or(0)];
        if nm == "ReturnStmt"
            || (nm == "VariableSetStmt"
                && !text.contains("stmt: Some(Node { node: Some(VariableSetStmt("))
        {
            continue;
        }
        if nm.ends_with("Stmt") && nm != "SelectStmt" {
            *stmts.entry(nm.to_string()).or_insert(0) += 1;
        }
    }
    use pb::node::Node as N;
    let explain_opts = match top.node.as_ref()? {
        N::ExplainStmt(e) => Some(
            e.options
                .iter()
                .filter_map(|o| match o.node.as_ref() {
                    Some(N::DefElem(d)) => Some(d.defname.clone()),
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    };
    let copy = match top.node.as_ref()? {
        N::CopyStmt(c) => Some((c.is_from, c.is_program)),
        _ => None,
    };
    let sub = match top.node.as_ref()? {
        N::TransactionStmt(x) => Some(match x.kind {
            1 | 2 => "Begin",
            3 => "Commit",
            4 | 7 => "Rollback",
            5 => "Savepoint",
            6 => "Release",
            _ => "?trans",
        }),
        N::GrantStmt(x) => Some(if x.is_grant { "Grant" } else { "Revoke" }),
        N::GrantRoleStmt(x) => Some(if x.is_grant { "GrantRole" } else { "Revoke" }),
        N::VacuumStmt(x) => Some(if x.is_vacuumcmd { "Vacuum" } else { "Analyze" }),
        N::CreateFunctionStmt(x) => Some(if x.is_procedure {
            "CreateProcedure"
        } else {
            "CreateFunction"
        }),
        N::VariableSetStmt(x) => Some(if x.kind == 5 || x.kind == 6 {
            "Reset"
        } else {
            "Set"
        }),
        N::CreateTableAsStmt(x) => Some(if x.objtype == pb::ObjectType::ObjectMatview as i32 {
            "CreateMaterializedView"
        } else {
            "CreateTableAs"
        }),
        _ => None,
    };
    Some(Theirs {
        sub,
        top: variant(top),
        stmts,
        into_clause: text.contains("into_clause: Some("),
        explain_opts,
        copy,
    })
}

fn check(
    sql: &str,
    pairs: &BTreeSet<(String, String)>,
    by_kind: &BTreeMap<String, Vec<String>>,
    findings: &mut Vec<String>,
) -> bool {
    let Some(o) = ours(sql, by_kind) else {
        return false;
    };
    let Some(t) = theirs(sql) else {
        findings.push(format!("WE-ACCEPT-THEY-REJECT [{:?}] {sql}", o.kind));
        return true;
    };
    if !pairs.contains(&(o.kind.name().to_string(), t.top.clone())) {
        findings.push(format!("KIND {:?} vs {} :: {sql}", o.kind, t.top));
    }
    if let Some(sub) = t.sub
        && o.kind.name() != sub
    {
        findings.push(format!("SUBKIND ours {:?} theirs {sub} :: {sql}", o.kind));
    }
    if o.stmts != t.stmts {
        findings.push(format!(
            "STMTS ours {:?} theirs {:?} :: {sql}",
            o.stmts, t.stmts
        ));
    }
    if t.into_clause {
        findings.push(format!("SELECT-INTO accepted :: {sql}"));
    }
    let uni = o
        .explain_opts
        .as_ref()
        .is_some_and(|v| v.iter().any(|x| x.starts_with("?unicode")));
    if o.explain_opts != t.explain_opts && !uni {
        findings.push(format!(
            "EXPLAIN-OPTS ours {:?} theirs {:?} :: {sql}",
            o.explain_opts, t.explain_opts
        ));
    }
    if o.copy != t.copy {
        findings.push(format!(
            "COPY ours {:?} theirs {:?} :: {sql}",
            o.copy, t.copy
        ));
    }
    true
}

fn has_abort_risk(s: &str) -> bool {
    let u = s.to_ascii_uppercase();
    u.contains("LIMIT")
        || u.contains("OFFSET")
        || u.contains("FETCH FIRST")
        || u.contains("FETCH NEXT")
}

fn run(seed: u64, n: usize) {
    let (pairs, by_kind) = kind_table();
    let mut r = R(seed);
    let mut findings = Vec::new();
    let mut accepted = 0usize;
    let mut kinds: BTreeSet<String> = BTreeSet::new();
    let mut tried = 0usize;
    for i in 0..n {
        let base = stmt(&mut r, 0);
        let sql = if i % 3 == 0 {
            base
        } else {
            mutate(&mut r, &base)
        };
        let known = (sql.contains("RECURSIVE VIEW") && sql.contains("CHECK OPTION"))
            || (sql.contains("OUT") && sql.contains("RETURNS TABLE"))
            || (sql.contains("ONLY") && sql.contains("*") && sql.starts_with("ALTER TABLE"))
            || sql.contains("TIME ZONE INTERVAL")
            || (sql.starts_with("GRANT") && sql.contains(" WITH "));
        if has_abort_risk(&sql) || known {
            continue;
        }
        tried += 1;
        if check(&sql, &pairs, &by_kind, &mut findings) {
            accepted += 1;
            if let Some(o) = ours(&sql, &by_kind) {
                kinds.insert(o.kind.name().to_string());
            }
        }
    }
    let mut uniq: Vec<String> = findings.clone();
    uniq.sort();
    uniq.dedup();
    eprintln!(
        "RV14B seed={seed} tried={tried} strict_accepted={accepted} kinds={} findings={}",
        kinds.len(),
        uniq.len()
    );
    for f in uniq.iter().take(80) {
        eprintln!("  {f}");
    }
    assert!(uniq.is_empty(), "{} findings", uniq.len());
}

#[test]
fn rv14b_ddl_utility_fuzz_vs_libpg_query() {
    let n: usize = std::env::var("RV14B_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000);
    let seed: u64 = std::env::var("RV14B_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    sql_text::stack::spawn_big_stack("rv14b".into(), move || run(seed, n))
        .unwrap()
        .join()
        .unwrap();
}

/// Hand probes: verdicts printed (Strict kind / libpg_query top).
#[test]
fn rv14b_hand_probes() {
    let cases = [
        "EXPLAIN (\"analyze\") DELETE FROM t",
        "EXPLAIN (U&\"analyz\\0065\") DELETE FROM t",
        "EXPLAIN (\"ANALYZE\") DELETE FROM t",
        "EXPLAIN ANALYZE CREATE TABLE x AS WITH d AS (DELETE FROM t RETURNING 1) SELECT 1",
        "EXPLAIN ANALYZE SELECT * INTO z FROM t",
        "PREPARE p AS SELECT * INTO z FROM t",
        "CREATE SCHEMA s CREATE TABLE t AS SELECT 1",
        "CREATE SCHEMA s DELETE FROM t",
        "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC DELETE FROM t; SELECT 1; END",
        "CREATE RULE r AS ON INSERT TO t DO INSTEAD (DELETE FROM u; DELETE FROM v)",
        "DO $$ BEGIN DELETE FROM t; END $$",
        "COPY t TO PROGRAM 'x'",
        "COPY (DELETE FROM t RETURNING *) TO STDOUT",
        "COPY (WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d) TO PROGRAM 'x'",
        "GRANT SELECT TO u",
        "GRANT ALL TO u",
        "SET SESSION AUTHORIZATION DEFAULT",
        "SET role = 'r'",
        "SET \"role\" = r",
        "EXPLAIN (ANALYZE) EXECUTE p",
        "CREATE TABLE t AS EXECUTE p",
        "EXPLAIN (SELECT 1)",
        "EXPLAIN (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
        "EXPLAIN ((SELECT 1))",
        "EXPLAIN (analyze) (SELECT 1)",
        "EXPLAIN (VALUES (1))",
        "EXPLAIN (TABLE t)",
        "PREPARE p AS (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
    ];
    let (_pairs, by_kind) = kind_table();
    sql_text::stack::spawn_big_stack("rv14b-hand".into(), move || {
        for c in cases {
            let o = ours(c, &by_kind);
            let t = theirs(c);
            eprintln!(
                "HAND {c:?}\n   ours={:?} stmts={:?} opts={:?}\n   theirs={:?} stmts={:?} opts={:?}",
                o.as_ref().map(|o| o.kind),
                o.as_ref().map(|o| &o.stmts),
                o.as_ref().and_then(|o| o.explain_opts.clone()),
                t.as_ref().map(|t| &t.top),
                t.as_ref().map(|t| &t.stmts),
                t.as_ref().and_then(|t| t.explain_opts.clone()),
            );
        }
    })
    .unwrap()
    .join()
    .unwrap();
}

/// Probes from a file (one per line): prints Strict kind vs libpg_query top.
#[test]
fn rv14b_file_probes() {
    let Ok(path) = std::env::var("RV14B_FILE") else {
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let (pairs, by_kind) = kind_table();
    sql_text::stack::spawn_big_stack("rv14b-file".into(), move || {
        for c in text.lines().filter(|l| !l.trim().is_empty()) {
            let o = ours(c, &by_kind);
            let t = theirs(c);
            let mut f = Vec::new();
            check(c, &pairs, &by_kind, &mut f);
            eprintln!(
                "P ours={:<12} theirs={:<20} {}{c}",
                format!("{:?}", o.as_ref().map(|o| o.kind)),
                format!("{:?}", t.as_ref().map(|t| t.top.clone())),
                if f.is_empty() { "" } else { "!! " }
            );
            for x in f {
                eprintln!("    {x}");
            }
        }
    })
    .unwrap()
    .join()
    .unwrap();
}
