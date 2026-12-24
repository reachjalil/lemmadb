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

-- PostgreSQL reads some forms of times and intervals that nobody writes, and LemmaDB refuses them.
SELECT '2024-02-29 12::45'::timestamp;
SELECT 'P1-2'::interval;
SELECT '1-1.2'::interval;
SET TIME ZONE INTERVAL '2' HOUR TO MINUTE;
SET TIME ZONE INTERVAL '2:30' HOUR;
RESET TimeZone;

-- The last second of all has a fraction, and PostgreSQL rounds it to a time that it can't read again.
SELECT '294276-12-31 23:59:59.999999'::timestamp(0);
SELECT '294277-01-01 00:00:00'::timestamp;

-- Some of PostgreSQL's catalog is missing. If a query of that is refused, an open transaction stays open, unlike after
-- any other error. psql sends such a query for some words behind which somebody presses Tab, and shows nothing of it.
BEGIN;
INSERT INTO much VALUES (3, 3);
SELECT tablename FROM pg_catalog.pg_stats WHERE tablename = 'much';
COMMIT;
SELECT count(*) FROM much;

-- A subquery in FROM runs whole here. PostgreSQL often makes one query of the two, and then it never works out what
-- the outer one doesn't use, so it doesn't meet the errors there.
SELECT small FROM (SELECT small, 1 / (small - 1) AS part FROM much) AS m ORDER BY small;

-- PostgreSQL works out what has no column in it before it reads any row. LemmaDB does so for each row that needs it, and
-- none does here.
SELECT 1 / 0 FROM much WHERE small = 9;
SELECT CASE WHEN small = 9 THEN 1 / 0 END FROM much;

-- PostgreSQL's grammar has no BETWEEN, IN or LIKE behind DEFAULT, unless there are parentheses around it.
CREATE TABLE strict (inside boolean DEFAULT 1 BETWEEN 0 AND 2);

-- If a constant settles a result, PostgreSQL leaves out what stands next to it. LemmaDB works out the parts from left to
-- right. Only the conditions of a WHERE that have no column in them come first there too.
SELECT 1 / (small - 1) + NULL AS nothing FROM much WHERE small = 1;
SELECT NULL + 1 / (small - 1) AS nothing FROM much WHERE small = 1;
SELECT 1 / (small - 1) > 0 AND false AS no FROM much WHERE small = 1;
SELECT false AND 1 / (small - 1) > 0 AS no FROM much WHERE small = 1;
SELECT small FROM much WHERE 1 / (small - 1) > 0 AND false;

-- The number of a table follows from its name, so it changes with RENAME.
CREATE TABLE before AS SELECT 'much'::regclass::oid AS number;
ALTER TABLE much RENAME TO little;
SELECT 'little'::regclass::oid = number AS same FROM before;
ALTER TABLE little RENAME TO much;
SELECT 'much'::regclass::oid = number AS same FROM before;

-- The catalog has a check as it was written, without the casts and the parentheses that PostgreSQL adds.
CREATE TABLE priced (price numeric(6, 2), CONSTRAINT sane CHECK (price > 0 AND price < 1000));
SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conname = 'sane';

-- A superuser of PostgreSQL can change the catalog.
INSERT INTO pg_am (amname) VALUES ('mine');
UPDATE pg_attribute SET attnotnull = true WHERE attname = 'nothing';

-- Nobody can write to a view, and the error says to which table to go. PostgreSQL does it, if the view is simple.
CREATE TABLE pet (id int, name text);
CREATE VIEW named AS SELECT id, name FROM pet;
CREATE VIEW first_ones AS SELECT name FROM named WHERE id < 3;
INSERT INTO named VALUES (1, 'Rex');
UPDATE first_ones SET name = 'Max';
DELETE FROM pet;

-- The text of a view says which columns of each table it knows, and it is on one line.
SELECT pg_get_viewdef('named'::regclass);
SELECT definition FROM pg_views WHERE viewname = 'first_ones';

-- A view can't get a query that reads the view itself. In PostgreSQL that can be done, and then nobody can read it.
CREATE OR REPLACE VIEW named AS SELECT 1 AS id, name FROM first_ones;
SELECT * FROM named;
DROP VIEW named CASCADE;

-- EXPLAIN says how a query is done, without guesses of what it costs.
CREATE INDEX much_small ON much (small);
EXPLAIN SELECT * FROM much WHERE small = 1;

-- A place from the end counts in its own array. PostgreSQL counts it in the first array at that depth, and only for a json.
SELECT '{"a":[1,2,3],"b":[4,5]}'::json #> '{b,-1}' AS json, '{"a":[1,2,3],"b":[4,5]}'::jsonb #> '{b,-1}' AS jsonb;

-- Nobody can connect to a template here, and pg_database says so.
SELECT datname, datallowconn FROM pg_database WHERE datistemplate ORDER BY datname;

-- The schema `public` is always there. DROP SCHEMA takes what is in it, and only then CREATE SCHEMA can make it.
SET client_min_messages = warning;
DROP SCHEMA public CASCADE;
RESET client_min_messages;
SELECT current_schema();
CREATE TABLE again (a int);
CREATE SCHEMA public;
CREATE SCHEMA IF NOT EXISTS public;
DROP TABLE IF EXISTS again;
CREATE SCHEMA public;

-- Whoever is alone in a database can rename it. The first client that reads a table of an older one gives it a name, and
-- if that was the wrong one, that client is in there. Its connection ends with the next statement.
ALTER DATABASE postgres RENAME TO shop;
