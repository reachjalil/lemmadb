-- Tables that are made of a query
CREATE TABLE item (id serial PRIMARY KEY, name varchar(5) NOT NULL DEFAULT 'x', price numeric(5, 2) CHECK (price > 0));
INSERT INTO item (name, price) VALUES ('ale', 1.5), ('bun', 2.25), ('cod', NULL);
CREATE TABLE cheap AS SELECT * FROM item WHERE price < 2;
SELECT * FROM cheap;
CREATE TABLE names (nr, "Name") AS SELECT id, name, price * 2 AS twice FROM item ORDER BY id DESC;
SELECT * FROM names;

-- The types come along with their lengths, but not NOT NULL, defaults, keys and checks
INSERT INTO cheap VALUES (1, NULL, -5), (1, 'fives', 7.123), (NULL, NULL, NULL);
SELECT * FROM cheap ORDER BY price;
INSERT INTO cheap (name) VALUES ('longer');
INSERT INTO cheap (price) VALUES (1234.5);
SELECT pg_typeof(nr), pg_typeof("Name"), pg_typeof(twice) FROM names LIMIT 1;
CREATE TABLE kinds AS SELECT 1 AS i, 2.5 AS n, 'x' AS t, NULL AS u, true AS b, date '2026-01-02' AS d, 'a'::char(3) AS c, 1e3::real AS r;
SELECT pg_typeof(i), pg_typeof(n), pg_typeof(t), pg_typeof(u), pg_typeof(b), pg_typeof(d), pg_typeof(c), pg_typeof(r) FROM kinds;
INSERT INTO kinds (c) VALUES ('four');

-- Every kind of query
CREATE TABLE a1 AS VALUES (1, 'one'), (2, 'two');
SELECT * FROM a1;
CREATE TABLE a2 AS (SELECT 1 AS n UNION SELECT 2 ORDER BY n DESC);
SELECT * FROM a2;
CREATE TABLE a3 AS SELECT sum(price), count(*) FROM item;
SELECT * FROM a3;
CREATE TABLE a4 AS SELECT;
SELECT count(*) FROM a4;
CREATE TABLE a5 AS SELECT count(*) FROM (SELECT name FROM item WHERE id IN (SELECT id FROM cheap)) s;
SELECT * FROM a5;

-- Without its rows
CREATE TABLE b1 AS SELECT id, 1 / 0 AS never FROM item WITH NO DATA;
SELECT * FROM b1;
CREATE TABLE b2 AS SELECT id FROM item WITH DATA;
SELECT count(*) FROM b2;
CREATE TABLE IF NOT EXISTS b2 AS SELECT id / 0 FROM item;
CREATE TABLE IF NOT EXISTS b2 AS SELECT nosuch FROM item;
SELECT count(*) FROM b2;

-- In a transaction
BEGIN;
CREATE TABLE b3 AS SELECT * FROM item;
ALTER TABLE b3 ADD PRIMARY KEY (id);
INSERT INTO b3 VALUES (1);
ROLLBACK;
SELECT * FROM b3;
CREATE TABLE b3 AS SELECT id / (id - 3) FROM item;
SELECT * FROM b3;

-- What isn't right
CREATE TABLE item AS SELECT 1 / 0 AS a;
CREATE TABLE c1 AS SELECT 1, 2;
CREATE TABLE c1 AS SELECT id AS a, name AS a FROM item;
CREATE TABLE c1 (a, b) AS SELECT id AS a FROM item;
CREATE TABLE c1 (xmin) AS SELECT id AS a FROM item;
CREATE TABLE c1 (a, a) AS SELECT 1, 2;
CREATE TABLE c1 AS SELECT nosuch FROM item;
-- The names of the columns come before what goes wrong with a row
CREATE TABLE c1 AS SELECT id / 0 AS a, name AS a FROM item;
CREATE TABLE c1 (a, b) AS SELECT id / 0 FROM item;
CREATE TABLE IF NOT EXISTS item (a, b) AS SELECT 1;
CREATE TABLE c1 (a int) AS SELECT 1;
CREATE TABLE c1 (a, b int);
CREATE TABLE c1 (a);
CREATE TABLE c1 AS SELECT 1 AS a WITH NO x;
CREATE TABLE c1 AS SELECT 1 AS a WITH x;
CREATE TABLE c1 AS DELETE FROM item RETURNING id;
PREPARE make AS CREATE TABLE c1 AS SELECT 1;

-- How much room a page keeps, which changes nothing, and tables that need not be there after a crash
CREATE TABLE d1 (a int) WITH (fillfactor = 75);
CREATE UNLOGGED TABLE d2 (a) WITH (fillfactor = 100) AS SELECT 1;
CREATE INDEX ON d1 (a) WITH (fillfactor = '80');
CREATE TABLE d3 (a int) WITH (fillfactor = 9);
CREATE INDEX ON d1 (a) WITH (fillfactor = 101);
SELECT * FROM d1, d2;
