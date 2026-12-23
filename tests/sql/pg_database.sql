-- The list of databases, where tools look for a name before they make it
SELECT 1 FROM pg_database WHERE datname = 'postgres';
SELECT 1 FROM pg_database WHERE datname = 'shop';
SELECT FROM pg_database WHERE datname = 'postgres';
SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_database WHERE datname = 'shop') AS shop;
SELECT datname FROM pg_database ORDER BY datname;
SELECT datname FROM "pg_catalog"."pg_database" WHERE datname LIKE 'post%' LIMIT 1;
SELECT datname FROM PG_CATALOG.PG_DATABASE WHERE datallowconn AND NOT datistemplate;

-- What it says of each
SELECT datname, encoding, datistemplate, dathasloginevt, datconnlimit, datcollate, datctype, datlocale, daticurules,
  datcollversion FROM pg_database ORDER BY 1;
SELECT pg_typeof(datname)::text, pg_typeof(encoding)::text, pg_typeof(datistemplate)::text, pg_typeof(datcollate)::text,
  pg_typeof(datlocale)::text FROM pg_database WHERE datname = current_database();
SELECT oid, datdba, datlocprovider, dattablespace FROM pg_database ORDER BY 1;
SELECT nothing FROM pg_database;
SELECT d.nothing FROM pg_database AS d;
SELECT d.oid FROM pg_database;

-- It is a source like any other.
SELECT pg_database.datname FROM pg_database WHERE pg_database.datname = 'postgres';
SELECT a.datname, b.encoding FROM pg_database a JOIN pg_database b ON a.datname = b.datname ORDER BY 1;
SELECT name, encoding FROM (VALUES ('postgres'), ('shop')) AS v (name) LEFT JOIN pg_database ON datname = name ORDER BY 1;
SELECT datname FROM pg_database, pg_database;
SELECT count(*) FROM (SELECT datname FROM pg_database UNION ALL SELECT 'shop') AS both_of_them;
CREATE TABLE seen AS SELECT datname, encoding FROM pg_database;
SELECT * FROM seen ORDER BY datname;
UPDATE seen SET encoding = 0 WHERE datname NOT IN (SELECT datname FROM pg_database WHERE datistemplate) RETURNING *;

-- A WITH comes before it, and a table in public behind it.
WITH pg_database AS (SELECT 1 AS one) SELECT * FROM pg_database;
WITH pg_database AS (SELECT 1 AS one) SELECT count(*) FROM pg_catalog.pg_database;
SELECT * FROM public.pg_database;
CREATE TABLE pg_database (id int);
INSERT INTO public.pg_database VALUES (1);
SELECT count(*) FROM pg_database;
SELECT pg_database.* FROM public.pg_database;
SET search_path = '';
SELECT count(*) FROM pg_database;
DROP TABLE public.pg_database;
