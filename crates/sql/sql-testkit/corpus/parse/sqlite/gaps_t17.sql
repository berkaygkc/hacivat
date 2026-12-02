-- owner: Task 20 (R-M5-20). Hacivat-authored SQLite statements for ADR 0010 `## m5-t17`: the
-- known gaps (fail closed), the known over-acceptance, the reserved-list positions ("Task 20's
-- differential confirms the list against the server") and the `## m5-t17` carry (a trigger
-- named `AFTER`), checked against the bundled SQLite by
-- `hacivat-exec/tests/docker_m5_parse_oracle.rs`. Names are those of the test's seeded
-- database (t, u, v, kw, customers, ...); new objects carry fresh names. A trigger body is
-- written on one line. One entry per `;` at a line end; `--` lines at the start are comments.
-- R-M5-73: the entries of a `-- section: gaps` block are deliberate gaps, left out of the rate's
-- denominator (never out of a bucket or a listing); any other `-- section:` line ends the block.
-- A gap Task 17's `probes.txt` already holds as a `gap` probe is not written again here.
--
-- section: gaps
-- Known gaps.
SELECT a 'x' FROM t;
SELECT a AS 'x' FROM t;
SELECT * FROM t 'x';
CREATE TABLE hv_t20_q ('a', "b");
SELECT 1 WHERE 1 IN t;
SELECT a FROM t WHERE a NOT IN main.u;
SELECT string_agg(a, ',' ORDER BY b DESC) FROM t;
SELECT count(DISTINCT a ORDER BY a) FROM t;
CREATE INDEX temp.hv_t20_ix ON t (a);
DROP INDEX main.t_ab;
CREATE TABLE hv_t20_d (a INT DEFAULT true);
CREATE TABLE hv_t20_d (a INT DEFAULT current_date);
BEGIN DEFERRED TRANSACTION;
END TRANSACTION;
COMMIT TRANSACTION hv_t20_tx;
CREATE TABLE hv_t20_r (a REFERENCES t (id) ON DELETE SET DEFAULT ON UPDATE NO ACTION);
CREATE TABLE hv_t20_r (a REFERENCES t (id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE hv_t20_n (a NOT NULL ON CONFLICT IGNORE);
CREATE TABLE hv_t20_n (a CHECK (a > 0) ON CONFLICT ROLLBACK);
CREATE TABLE hv_t20_m (a REFERENCES t (id) MATCH other);
CREATE TABLE hv_t20_m (a REFERENCES t (id) MATCH FULL);
CREATE TABLE hv_t20_m (a INTEGER, PRIMARY KEY (a AUTOINCREMENT));
SELECT a key FROM t;
SELECT a action FROM t;
SELECT * FROM t over;
SELECT * FROM t filter;
CREATE TRIGGER hv_t20_tg AFTER INSERT ON t BEGIN WITH c AS (SELECT 1) INSERT INTO log SELECT * FROM c; END;
SELECT * FROM t, u ON t.a = u.a;
SELECT * FROM t, u USING (a);
ALTER TABLE t ADD CONSTRAINT hv_t20_c CHECK (a > 0);
ALTER TABLE t ALTER COLUMN a SET NOT NULL;
ALTER TABLE t ALTER COLUMN a DROP NOT NULL;
ALTER TABLE t DROP CONSTRAINT hv_t20_c;
-- section: over-acceptance
-- Known over-acceptance (no effect: the resolver refuses them after the parse).
SELECT RAISE(IGNORE);
SELECT RAISE(ABORT, 'x') FROM t;
SELECT a FROM t WHERE row_number() OVER () > 1;
SELECT a FROM t GROUP BY rank() OVER ();
-- Reserved-list positions: names, bare aliases, expression starts, type-name words.
SELECT indexed FROM kw;
SELECT t.indexed FROM t;
SELECT a AS indexed FROM t;
SELECT a indexed FROM t;
SELECT * FROM t AS indexed;
SELECT * FROM t indexed;
SELECT * FROM t AS left;
SELECT * FROM t left;
SELECT * FROM t AS natural;
SELECT a AS cross FROM t;
SELECT a cross FROM t;
SELECT a rollback FROM t;
SELECT a AS rollback FROM t;
SELECT rollback FROM kw;
CREATE TABLE hv_t20_w (rollback INT, indexed INT, join INT, left INT);
CREATE TABLE hv_t20_w (a indexed text);
CREATE TABLE hv_t20_w (a left join);
CREATE TABLE hv_t20_w (a raise cast);
CREATE TABLE if (a);
CREATE TABLE IF NOT EXISTS if (a);
CREATE TABLE "if" (a);
SELECT cast FROM kw;
SELECT raise FROM kw;
SELECT current_date();
SELECT current_time FROM t;
SELECT glob(a, b), like(a, b), match(a, b), regexp(a, b) FROM t;
SELECT replace(a, 'x', 'y'), "replace" FROM t;
SELECT a FROM t WHERE a REGEXP 'x';
SELECT a FROM t WHERE a MATCH 'x';
SELECT * FROM t INDEXED BY t_ab;
SELECT * FROM t NOT INDEXED;
SELECT * FROM t AS x INDEXED BY t_ab;
SELECT window FROM kw WINDOW w AS (ORDER BY 1);
SELECT over FROM kw;
SELECT filter FROM kw;
SELECT count(*) FILTER (WHERE a > 1) OVER (PARTITION BY b) FROM t;
SELECT count(*) OVER w FROM t WINDOW w AS (PARTITION BY a);
SELECT count(*) OVER (w ORDER BY b) FROM t WINDOW w AS (PARTITION BY a);
SELECT count(*) OVER indexed FROM t WINDOW indexed AS ();
SELECT count(*) OVER filter FROM t WINDOW filter AS ();
-- The `## m5-t17` carry: a trigger named AFTER, BEFORE, INSTEAD.
CREATE TRIGGER AFTER INSERT ON t BEGIN SELECT 1; END;
CREATE TRIGGER BEFORE INSERT ON t BEGIN SELECT 1; END;
CREATE TRIGGER INSTEAD OF INSERT ON v BEGIN SELECT 1; END;
CREATE TRIGGER hv_t20_tg AFTER INSERT ON t BEGIN SELECT 1; END;
CREATE TRIGGER hv_t20_tg INSTEAD OF UPDATE OF a ON v FOR EACH ROW WHEN NEW.a > 0 BEGIN UPDATE t SET a = NEW.a WHERE id = OLD.id; END;
CREATE TEMP TRIGGER hv_t20_tg BEFORE DELETE ON t BEGIN SELECT RAISE(ABORT, 'no'); END;
CREATE TRIGGER IF NOT EXISTS hv_t20_tg AFTER UPDATE ON t BEGIN INSERT INTO log VALUES (OLD.a); DELETE FROM u WHERE a = NEW.a; END;
CREATE TRIGGER hv_t20_tg AFTER INSERT ON t BEGIN INSERT INTO log DEFAULT VALUES; END;
CREATE TRIGGER hv_t20_tg AFTER INSERT ON t BEGIN UPDATE t SET a = 1 FROM u WHERE u.id = t.id; END;
CREATE TRIGGER hv_t20_tg AFTER INSERT ON t BEGIN INSERT INTO log SELECT a FROM u RETURNING x; END;
CREATE TRIGGER hv_t20_tg AFTER INSERT ON t BEGIN SELECT 1 END;
CREATE TRIGGER hv_t20_tg AFTER INSERT ON t BEGIN END;
-- Statements around the version gates (RETURNING 3.35, UPDATE FROM 3.33), upsert and VALUES.
INSERT INTO t (a) VALUES (1) RETURNING id, a AS x;
INSERT INTO t (id, a) VALUES (1, 2) ON CONFLICT (id) DO UPDATE SET a = excluded.a WHERE a > 0 ON CONFLICT DO NOTHING;
INSERT INTO t (a) SELECT a FROM u WHERE true ON CONFLICT DO NOTHING;
INSERT INTO t (a) SELECT a FROM u ON CONFLICT DO NOTHING;
UPDATE t SET a = u.a FROM u WHERE u.id = t.id RETURNING t.a;
UPDATE OR IGNORE t SET a = 1;
DELETE FROM t WHERE a = 1 RETURNING *;
DELETE FROM t WHERE a = 1 ORDER BY a LIMIT 1;
UPDATE t SET (a, b) = (1, 2);
UPDATE t SET (a, b) = (SELECT a, b FROM u);
REPLACE INTO t (a) VALUES (1);
INSERT OR REPLACE INTO t DEFAULT VALUES;
VALUES (1, 2), (3, 4);
VALUES (1) UNION SELECT 2;
SELECT * FROM (VALUES (1), (2));
WITH c (n) AS MATERIALIZED (SELECT 1) SELECT * FROM c;
WITH c (n) AS NOT MATERIALIZED (SELECT 1) SELECT * FROM c;
WITH RECURSIVE c (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 3) SELECT * FROM c;
SELECT a IS DISTINCT FROM b, a IS NOT DISTINCT FROM b FROM t;
SELECT a ->> '$.x', a -> '$.y' FROM t;
SELECT * FROM json_each('[1, 2]');
SELECT * FROM t, json_tree(t.doc);
SELECT * FROM pragma_table_info('t');
SELECT a COLLATE NOCASE FROM t;
SELECT a COLLATE "nocase" FROM t;
SELECT a COLLATE 'nocase' FROM t;
SELECT CAST(a AS INTEGER), CAST(a AS VARCHAR(10)), CAST(a AS DOUBLE PRECISION) FROM t;
SELECT a NOTNULL, a ISNULL, a NOT NULL FROM t;
SELECT -9223372036854775808, 0x7FFFFFFFFFFFFFFF, 1e10, .5, 5., 1_000;
SELECT X'0A', x'', 'a''b';
SELECT ?, ?1, :a, @b, $c, $d::e(f);
SELECT [bracketed] FROM t;
SELECT `back` FROM t;
-- Utility.
ATTACH DATABASE ':memory:' AS hv_t20_aux;
ATTACH ':memory:' AS hv_t20_aux KEY 'x';
DETACH DATABASE hv_t20_aux;
VACUUM;
VACUUM main;
VACUUM INTO '/tmp/hv_t20.db';
ANALYZE;
ANALYZE main.t;
REINDEX;
REINDEX t;
EXPLAIN SELECT 1;
EXPLAIN QUERY PLAN SELECT * FROM t;
EXPLAIN QUERY PLAN PRAGMA table_info(t);
SAVEPOINT hv_t20_sp;
RELEASE hv_t20_sp;
RELEASE SAVEPOINT hv_t20_sp;
ROLLBACK TO hv_t20_sp;
ROLLBACK TRANSACTION TO SAVEPOINT hv_t20_sp;
PRAGMA table_info(t);
PRAGMA main.table_info('t');
PRAGMA foreign_keys = ON;
PRAGMA user_version;
PRAGMA optimize;
PRAGMA wal_checkpoint;
PRAGMA integrity_check(10);
PRAGMA cache_size = -2000;
CREATE VIRTUAL TABLE hv_t20_vt USING fts5(a, b);
CREATE VIRTUAL TABLE IF NOT EXISTS hv_t20_vt USING rtree(id, x1, x2);
CREATE TABLE hv_t20_s (a INTEGER PRIMARY KEY, b TEXT NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE hv_t20_s (a ANY) STRICT;
CREATE TABLE hv_t20_g (a, b AS (a + 1) VIRTUAL, c GENERATED ALWAYS AS (a * 2) STORED);
CREATE TEMP TABLE hv_t20_t AS SELECT * FROM t;
CREATE VIEW hv_t20_v (x, y) AS SELECT a, b FROM t;
CREATE UNIQUE INDEX IF NOT EXISTS hv_t20_ix ON t (a COLLATE NOCASE DESC, b) WHERE a IS NOT NULL;
ALTER TABLE t RENAME TO hv_t20_t2;
ALTER TABLE t RENAME COLUMN a TO hv_t20_c;
ALTER TABLE t RENAME a TO hv_t20_c;
ALTER TABLE t ADD COLUMN hv_t20_c TEXT DEFAULT 'x' NOT NULL;
ALTER TABLE t ADD hv_t20_c;
ALTER TABLE t DROP COLUMN c;
ALTER TABLE t DROP c;
DROP VIEW IF EXISTS v;
DROP TRIGGER IF EXISTS main.trg;
DROP TABLE IF EXISTS main.hv_t20_none;
