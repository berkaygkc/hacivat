-- owner: Task 20 fix round 1 (the hostile review's closed-list overreach statements). Each is a
-- construct of Task 1d (ii)'s closed list: items 1 and 2 (refused on the final reduction: read as
-- post-parse) and item 3 (an early semantic check: read as a syntax error). Checked against the
-- bundled SQLite by `hacivat-exec/tests/docker_m5_parse_oracle.rs`; where we accept an item 1 or
-- 2 statement the grammar is wrong (the server refuses it on its grammar's own rule); an item 3
-- statement we accept goes on `closed-list.tsv` after a hand check. Names are the test's seeded
-- database's (t, u, v, ...); new objects carry fresh names. One entry per `;` at a line end.
--
-- Item 1: compound ORDER BY/LIMIT placement under a head other than SELECT/VALUES.
CREATE TABLE hv_t20_x AS SELECT 1 LIMIT 1 UNION SELECT 2;
INSERT INTO t (a) SELECT 1 ORDER BY 1 UNION SELECT 2;
CREATE VIEW hv_t20_vx AS SELECT 1 ORDER BY 1 UNION SELECT 2;
-- Item 2: an unknown table option in the trailing option list.
CREATE TABLE hv_t20_x (a INTEGER PRIMARY KEY) WITHOUT rowidx;
CREATE TABLE hv_t20_x (a INTEGER) STRICT, FOO;
-- Item 3: early semantic checks.
CREATE TEMP TABLE main.hv_t20_x (a);
CREATE TABLE hv_t20_x (a PRIMARY KEY, b PRIMARY KEY);
CREATE TABLE hv_t20_x (a, b DEFAULT 1 GENERATED ALWAYS AS (a));
CREATE TRIGGER hv_t20_g INSTEAD OF INSERT ON t BEGIN SELECT 1; END;
CREATE TRIGGER hv_t20_g BEFORE INSERT ON v BEGIN SELECT 1; END;
CREATE TABLE hv_t20_m (a INTEGER PRIMARY KEY DESC AUTOINCREMENT);
