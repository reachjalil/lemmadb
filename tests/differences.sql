-- Where LemmaDB answers unlike PostgreSQL on purpose. The two .out files beside this one show what each says.
-- What LemmaDB doesn't have at all is not here. It says so by name, with the code 0A000.

-- There is no numeric. PostgreSQL gives that type to a number with a point, so LemmaDB refuses such a number
-- where nothing else says what it is, and doesn't read it as a double, which would be nearly right.
SELECT 0.1 + 0.2;
SELECT 1::numeric;
SELECT 1.5::float8, 1.5 * 2::float8;

-- -0 is stored as 0. The two are equal, and LemmaDB stores equal numbers alike, so that an index finds both.
SELECT '-0'::float8, '-0'::float8 = 0 AS same;

-- PostgreSQL leaves the reading of a double to the C library, which can take one in hexadecimal.
SELECT '0x1.8p1'::float8;

-- PostgreSQL's average of integers is a numeric too. The sum of bigints is one, and here it has at most 64 bits.
CREATE TABLE much (small int, large bigint);
INSERT INTO much VALUES (1, 9223372036854775807), (2, 1);
SELECT avg(small) FROM much;
SELECT avg(small::float8) FROM much;
SELECT sum(large) FROM much WHERE small = 1;
SELECT sum(large) FROM much;

-- SERIALIZABLE is refused. LemmaDB compares what transactions write and not what they read, so it can't keep
-- that promise. PostgreSQL can.
BEGIN ISOLATION LEVEL SERIALIZABLE;
ROLLBACK;

-- Dates are read in one form only, so the hint is another one.
SELECT '2024-13-01'::date;
SELECT 'someday'::date;
SELECT 'January 8, 1999'::date;

-- An index can't be dropped inside of a transaction.
CREATE INDEX much_small ON much (small);
BEGIN;
DROP INDEX much_small;
ROLLBACK;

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

-- PostgreSQL has a type for the names of types. Here they are texts.
SELECT pg_typeof(1), pg_typeof(pg_typeof(1));

-- EXPLAIN says how a query is done, without guesses of what it costs.
EXPLAIN SELECT * FROM much WHERE small = 1;
