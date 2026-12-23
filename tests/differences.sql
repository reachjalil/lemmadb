-- Where LemmaDB answers unlike PostgreSQL on purpose. The two .out files beside this one show what each says.
-- What LemmaDB doesn't have at all is not here. It says so by name, with the code 0A000.

-- -0 is stored as 0. The two are equal, and LemmaDB stores equal numbers alike, so that an index finds both.
SELECT '-0'::float8, '-0'::float8 = 0 AS same;

-- PostgreSQL leaves the reading of a double to the C library, which can take one in hexadecimal.
SELECT '0x1.8p1'::float8;

-- An index looks at the bytes that a value is kept as. Those of 1.0 and 1.00 differ in a numeric without a scale.
CREATE TABLE much (small int, exact numeric);
INSERT INTO much VALUES (1, 1.0), (2, 1.00);
CREATE INDEX much_exact ON much (exact);

-- SERIALIZABLE is refused. LemmaDB compares what transactions write and not what they read, so it can't keep
-- that promise. PostgreSQL can.
BEGIN ISOLATION LEVEL SERIALIZABLE;
ROLLBACK;

-- Date errors can give different hints.
SELECT '2024-13-01'::date;
SELECT 'someday'::date;

-- The last second of all has a fraction, and PostgreSQL rounds it to a time that it can't read again.
SELECT '294276-12-31 23:59:59.999999'::timestamp(0);
SELECT '294277-01-01 00:00:00'::timestamp;

-- A query of PostgreSQL's catalog is refused, and an open transaction stays open, unlike after any other error. psql
-- sends such a query whenever somebody presses Tab, and shows nothing of it.
BEGIN;
INSERT INTO much VALUES (3, 3);
SELECT relname FROM pg_catalog.pg_class WHERE relname = 'much';
COMMIT;
SELECT count(*) FROM much;

-- A subquery in FROM runs whole here. PostgreSQL often makes one query of the two, and then it never works out what
-- the outer one doesn't use, so it doesn't meet the errors there.
SELECT small FROM (SELECT small, 1 / (small - 1) AS part FROM much) AS m ORDER BY small;

-- PostgreSQL works out what has no column in it before it reads any row. LemmaDB does so for each row that needs it, and
-- none does here.
SELECT 1 / 0 FROM much WHERE small = 9;
SELECT CASE WHEN small = 9 THEN 1 / 0 END FROM much;
UPDATE much SET small = 3000000000 WHERE small = 9;

-- PostgreSQL's grammar has no BETWEEN, IN or LIKE behind DEFAULT, unless there are parentheses around it.
CREATE TABLE strict (inside boolean DEFAULT 1 BETWEEN 0 AND 2);

-- If a constant settles a result, PostgreSQL leaves out what stands next to it. LemmaDB works out the parts from left to
-- right. Only the conditions of a WHERE that have no column in them come first there too.
SELECT 1 / (small - 1) + NULL AS nothing FROM much WHERE small = 1;
SELECT NULL + 1 / (small - 1) AS nothing FROM much WHERE small = 1;
SELECT 1 / (small - 1) > 0 AND false AS no FROM much WHERE small = 1;
SELECT false AND 1 / (small - 1) > 0 AS no FROM much WHERE small = 1;
SELECT small FROM much WHERE 1 / (small - 1) > 0 AND false;

-- PostgreSQL has a type for the names of types. Here they are texts.
SELECT pg_typeof(1), pg_typeof(pg_typeof(1));

-- EXPLAIN says how a query is done, without guesses of what it costs.
CREATE INDEX much_small ON much (small);
EXPLAIN SELECT * FROM much WHERE small = 1;

-- Nobody can connect to a template here, and pg_database says so. Its columns with the types oid, xid, "char" and
-- aclitem are missing.
SELECT datname, datallowconn FROM pg_database WHERE datistemplate ORDER BY datname;
SELECT oid FROM pg_database WHERE datname = 'postgres';
SELECT d.datdba FROM pg_database AS d WHERE datname = 'postgres';

-- Whoever is alone in a database can rename it. The first client that reads a table of an older one gives it a name, and
-- if that was the wrong one, that client is in there. Its connection ends with the next statement.
ALTER DATABASE postgres RENAME TO shop;
