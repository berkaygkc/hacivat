-- owner: Task 20 (R-M5-20, R-M5-40). Task 1d (ii)'s 85 discriminator statements (30 syntax
-- errors, 30 name errors over the seed schema, 25 edge statements; the spike report's tables),
-- as corpus entries: here they compare our Strict verdict with the bundled SQLite's prepare.
-- The discriminator itself is checked against the spike's table by
-- `sqlite_discriminator_reproduces_the_spike_table`. One entry per `;` at a line end.
--
-- Syntax errors (rows 1-30).
SELECT * FORM customers;
SELECT id, FROM customers;
SELECT * FROM customers WHERE;
SELECT * FROM customers WHERE id = = 1;
SELECT (1 + 2 FROM customers;
SELECT * FROM customers ORDER id;
SELECT * FROM customers LIMIT;
SELECT * FROM customers GROUP BY HAVING count(*) > 1;
SELECT * FROM orders o JOIN customers c ON;
SELECT 'unterminated FROM customers;
SELECT 1 UNION SELECT 2 ORDER BY 1 UNION SELECT 3;
SELECT * FROM customers LIMIT 1 UNION SELECT * FROM customers;
SELECT count(*) OVER (PARTITION id) FROM orders;
WITH x AS SELECT 1 SELECT * FROM x;
INSERT INTO customers VALUES;
INSERT customers (id) VALUES (1);
INSERT INTO customers (id, email VALUES (1, 'a');
INSERT INTO customers (id) VALUES (1) ON CONFLICT (id) DO UPDATE id = 2;
UPDATE customers id = 1;
UPDATE customers SET WHERE id = 1;
DELETE customers WHERE id = 1;
DELETE FROM customers WHERE id IN (1, 2;
CREATE TABLE t1 (a INTEGER PRIMARY, b TEXT);
CREATE TABLE t2 (a, b,);
CREATE INDEX ON customers (email);
CREATE VIEW v1 SELECT 1;
CREATE TRIGGER trg1 AFTER INSERT ON orders BEGIN SELECT 1 END;
ALTER TABLE customers ADD COLUMN;
DROP TABLE IF customers;
PRAGMA table_info(customers;
-- Name errors (rows 31-60).
SELECT * FROM customer;
SELECT nope FROM customers;
SELECT c.nope FROM customers c;
SELECT x.id FROM customers c;
SELECT * FROM customers WHERE nope = 1;
SELECT * FROM customers ORDER BY nope;
SELECT city, count(*) FROM customers GROUP BY nope;
SELECT city FROM customers GROUP BY city HAVING max(nope) > 1;
SELECT * FROM orders o JOIN missing m ON m.id = o.id;
SELECT * FROM orders o JOIN customers c ON c.nope = o.customer_id;
SELECT * FROM orders o JOIN customers c USING (nope);
SELECT (SELECT nope FROM products) FROM customers;
SELECT * FROM customers WHERE id IN (SELECT id FROM missing);
WITH x AS (SELECT id FROM customers) SELECT nope FROM x;
WITH x AS (SELECT 1 AS a) SELECT * FROM y;
SELECT * FROM nodb.customers;
INSERT INTO missing (a) VALUES (1);
INSERT INTO customers (nope) VALUES (1);
INSERT INTO audit_log (actor) SELECT nope FROM customers;
INSERT INTO customers (id, email, full_name) VALUES (1, 'a', 'b') ON CONFLICT (nope) DO NOTHING;
INSERT INTO audit_log (actor) VALUES ('x') RETURNING nope;
UPDATE missing SET a = 1;
UPDATE customers SET nope = 1;
UPDATE customers SET city = 'x' WHERE nope = 1;
DELETE FROM missing WHERE id = 1;
DELETE FROM customers WHERE nope = 1;
CREATE INDEX ix_missing ON missing (a);
CREATE INDEX ix_nope ON customers (nope);
DROP TABLE missing;
ALTER TABLE customers RENAME COLUMN nope TO other;
-- Edge statements (rows 61-85; row 72's trailing `;` and row 74's open comment are left out,
-- row 85's body `;` is the entry's last character before the terminator).
ALTER TABLE missing ADD COLUMN x INTEGER;
CREATE TRIGGER trg2 AFTER INSERT ON missing BEGIN SELECT 1; END;
CREATE TABLE customers (a INTEGER);
CREATE VIEW v2 AS SELECT nope FROM customers;
SELECT nofunc(1);
SELECT * FROM customers ORDER BY city COLLATE nocoll;
SELECT * FROM customers ORDER BY 99;
SELECT * FROM customers WHERE count(*) > 1;
SELECT 1 UNION SELECT 1, 2;
CREATE TABLE t3 (a INTEGER DEFAULT (b + 1));
CREATE VIRTUAL TABLE vt USING nomodule(a);
SELECT * FROM customers;
SELECT nope FROM customers WHERE;
INSERT INTO audit_log SELECT 1, 2, 3 LIMIT 1 UNION SELECT 1, 2, 3;
SELECT * FROM (SELECT 1 ORDER BY 1 UNION SELECT 2);
UPDATE customers SET city = 'x' ORDER BY id LIMIT 1;
DELETE FROM customers LIMIT 1;
CREATE TABLE t4 (a INTEGER) WITHOUT nothing;
CREATE TABLE t5 (a INTEGER, a TEXT);
CREATE TABLE t6 (a INTEGER) STRICTX;
CREATE VIEW v3 AS SELECT 1 LIMIT 1 UNION SELECT 2;
WITH x AS (SELECT 1) SELECT * FROM x LIMIT 1 UNION SELECT 2;
SELECT * FROM customers a NATURAL JOIN orders b ON a.id = b.customer_id;
CREATE TRIGGER trg3 AFTER INSERT ON orders BEGIN SELECT 1;;
