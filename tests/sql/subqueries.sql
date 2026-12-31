-- Queries inside of an expression: one value, IN and EXISTS.

CREATE TABLE country (id int PRIMARY KEY, name text, code bigint);
CREATE TABLE city (id int PRIMARY KEY, name text, country int, founded date);
CREATE INDEX ON city (country);
INSERT INTO country VALUES (1, 'Italy', 39), (2, 'France', 33), (3, 'Spain', NULL);
INSERT INTO city VALUES (1, 'Rome', 1, '0753-04-21 BC'), (2, 'Milan', 1, NULL), (3, 'Paris', 2, '0250-01-01 BC'),
    (4, 'Atlantis', NULL, NULL);

-- One value. Its column gives the name and the type, and without a row it is NULL.
SELECT (SELECT max(id) FROM city), (SELECT name FROM country WHERE id = 2) AS country, (SELECT 1 WHERE false) IS NULL;
SELECT (SELECT max(id) AS last FROM city), (SELECT max(id) FROM city)::text, (SELECT 'x') || 'y', -(SELECT 1);
SELECT pg_typeof((SELECT 'x')), pg_typeof((SELECT code FROM country WHERE id = 1)), pg_typeof((SELECT NULL));
SELECT name FROM city WHERE id = (SELECT max(id) FROM city);
SELECT name FROM city WHERE id BETWEEN (SELECT 2) AND (SELECT max(id) - 1 FROM city) ORDER BY id;
SELECT id, id * 100 / (SELECT count(*) FROM city) AS part FROM city ORDER BY id;
SELECT ((SELECT 1)), ((SELECT 1) + 1), (SELECT (SELECT (SELECT 3)));
SELECT coalesce((SELECT name FROM city WHERE id = 100), 'none');

-- In the other clauses
SELECT country, count(*), (SELECT count(*) FROM city) AS cities FROM city GROUP BY country
    HAVING count(*) >= (SELECT min(id) FROM city) ORDER BY country;
SELECT id FROM city ORDER BY id LIMIT (SELECT 2) OFFSET (SELECT 1);
SELECT n FROM generate_series((SELECT min(id) FROM city), (SELECT max(id) FROM city)) AS n;
SELECT c.name, k.name FROM city c LEFT JOIN country k ON c.country = k.id AND k.id IN (SELECT country FROM city WHERE id = 3)
    ORDER BY c.id;
SELECT sum((SELECT 2)), count(*) FROM city;
SELECT DISTINCT (SELECT 1) AS one FROM city ORDER BY (SELECT 1);

-- IN
SELECT name FROM city WHERE country IN (SELECT id FROM country WHERE name LIKE '%a%') ORDER BY id;
SELECT name FROM city WHERE country NOT IN (SELECT id FROM country WHERE name = 'Italy') ORDER BY id;
SELECT name FROM city WHERE country IN (SELECT id FROM country WHERE name = 'Peru');
SELECT name FROM city WHERE country IN (SELECT id FROM country WHERE name = 'Italy') AND id > 1;
SELECT name FROM city WHERE id = 3 OR country IN (SELECT id FROM country WHERE name = 'Italy') ORDER BY id;
SELECT id IN (SELECT code - 38 FROM country) AS there, id NOT IN (SELECT code - 38 FROM country) AS away FROM city ORDER BY id;

-- With no rows IN is false for NULL too, and with a NULL among them NOT IN is never true.
SELECT NULL IN (SELECT 1), NULL IN (SELECT 1 WHERE false), NULL NOT IN (SELECT 1 WHERE false);
SELECT 1 IN (SELECT NULL::int), 1 NOT IN (SELECT NULL::int), 1 IN (SELECT 1 WHERE false);
SELECT name FROM city WHERE id NOT IN (SELECT country FROM city) ORDER BY id;
SELECT name FROM city WHERE country NOT IN (SELECT id FROM country WHERE false) ORDER BY id;

-- Two pairs of parentheses change nothing, and in a list it is one value.
SELECT 3 IN ((SELECT id FROM city)), 3 IN ((SELECT 2), 3), 3 IN ((SELECT 2) + 1);
SELECT 3 IN ((SELECT id FROM city), 4);

-- Types are settled as for an equation.
SELECT '1' IN (SELECT id FROM city), 1 IN (SELECT 1.0::float8), 'Rome' IN (SELECT name FROM city);
SELECT '2024-01-01 00:00+00'::timestamptz IN (SELECT '2024-01-01'::date);
SELECT 1 IN (SELECT name FROM city);
SELECT 'x' IN (SELECT id FROM city);
SELECT id FROM city WHERE id IN (SELECT id FROM country WHERE name = $1) AND name = $2 \bind Italy Rome \g
SELECT name FROM city WHERE $1 IN (SELECT id FROM country) ORDER BY id LIMIT (SELECT $2::int) \bind 3 2 \g
SELECT (SELECT $1), (SELECT name FROM city WHERE id = $2) \bind x 3 \g

-- EXISTS asks for a row, and not for what is in it.
SELECT EXISTS (SELECT 1 FROM city WHERE id = 3), EXISTS (SELECT * FROM city WHERE id = 30) AS thirty;
SELECT EXISTS (SELECT), NOT EXISTS (SELECT id, name FROM city), EXISTS (SELECT count(*) FROM city WHERE false);
SELECT EXISTS (SELECT 1 / 0), EXISTS (SELECT id FROM city ORDER BY id OFFSET 4), EXISTS (SELECT id FROM city LIMIT 0);
SELECT EXISTS ((SELECT 1)), EXISTS (SELECT country FROM city GROUP BY country HAVING count(*) > 2);
SELECT EXISTS (SELECT DISTINCT country FROM city), EXISTS (SELECT DISTINCT 1 / 0 FROM city) AS zero;
SELECT EXISTS (SELECT DISTINCT country FROM city OFFSET 2), EXISTS (SELECT DISTINCT country FROM city OFFSET 3) AS three;

-- In FROM
SELECT * FROM (SELECT id, upper(name) AS name, 'x' FROM city) AS c WHERE c.id > 2 ORDER BY c.id;
SELECT count(*), max(n) FROM (SELECT country, count(*) AS n FROM city GROUP BY country) AS c;
SELECT k.name, c.cities FROM country k LEFT JOIN (SELECT country, count(*) AS cities FROM city GROUP BY country) c
    ON c.country = k.id ORDER BY k.id;
SELECT x.name FROM (SELECT id, name FROM city ORDER BY id DESC LIMIT 2) x WHERE x.id < 4;
SELECT a FROM (SELECT a + 1 AS a FROM (SELECT a + 1 AS a FROM (SELECT 1 AS a) x) x) x;
SELECT x.id, y.id FROM (SELECT id FROM city) x, (SELECT id FROM country WHERE id <> 2) y WHERE x.id = y.id + 1 ORDER BY 1;
SELECT count(*) FROM (SELECT) AS nothing, (SELECT 1 WHERE false) AS never;
SELECT pg_typeof(x."?column?") FROM (SELECT 'x') AS x;
SELECT a FROM (SELECT 1 AS a, 2 AS a) x;
SELECT * FROM (SELECT 1 AS a) x, (SELECT 2 AS b) x;
SELECT x.name, count(*) FROM (SELECT id, name FROM city) x GROUP BY x.id;
SELECT * FROM (SELECT nothing) x;

-- A statement reads all that it needs before it writes, so it never sees its own changes.
INSERT INTO city (id, name, country)
    VALUES ((SELECT max(id) + 1 FROM city), 'Lyon', (SELECT id FROM country WHERE name = 'France')),
           ((SELECT max(id) + 2 FROM city), 'Nice', 2)
    RETURNING *, (SELECT count(*) FROM city) AS cities;
INSERT INTO city (id, name) SELECT 7, 'Turin' WHERE NOT EXISTS (SELECT 1 FROM city WHERE name = 'Turin');
INSERT INTO city (id, name) SELECT 8, 'Turin' WHERE NOT EXISTS (SELECT 1 FROM city WHERE name = 'Turin');
INSERT INTO city (id, name) VALUES (7, 'Torino')
    ON CONFLICT (id) DO UPDATE SET country = (SELECT id FROM country WHERE name = 'Italy'), name = excluded.name
    WHERE EXISTS (SELECT 1 FROM country) RETURNING *;
UPDATE city SET country = (SELECT max(id) FROM country), id = id + (SELECT max(id) FROM city)
    WHERE country IN (SELECT id FROM country WHERE name = 'Italy')
    RETURNING id, name, country, (SELECT max(id) FROM city) AS before;
DELETE FROM city WHERE id IN (SELECT id FROM city ORDER BY id DESC LIMIT 2) RETURNING id;
SELECT id, name, country FROM city ORDER BY id;

-- An error in a subquery only counts if a row asks for the value.
SELECT (SELECT id FROM city);
SELECT CASE WHEN (SELECT count(*) FROM city) = 1 THEN (SELECT id FROM city) ELSE 0 END AS only;
SELECT id FROM city WHERE founded > '2024-01-01' AND country + 1 = (SELECT id FROM city);
SELECT id FROM city WHERE country + 1 = (SELECT id FROM city);

-- What can't be
SELECT (SELECT 1, 2);
SELECT (SELECT);
SELECT 1 IN (SELECT 1, 2);
SELECT 1 IN (SELECT);
SELECT id FROM city WHERE (SELECT 1);
SELECT id FROM city WHERE id = (SELECT id FROM nowhere);
SELECT id FROM city WHERE id IN (SELECT nothing);
SELECT id FROM city LIMIT (SELECT name FROM city);
SELECT exists(1);
CREATE TABLE bad (a int CHECK (a > (SELECT 1)));
CREATE TABLE bad (a int, CHECK (EXISTS (SELECT 1)));
CREATE TABLE bad (a int DEFAULT (SELECT 1));
UPDATE city SET id = (SELECT name FROM city);

-- The value of a strict operator is known before its subquery runs.
SELECT (SELECT 1/0) = NULL::int, NULL::int - (SELECT 1/0);
SELECT (SELECT 1/0) = nullif(1 + 2, 3), (SELECT 1/0) + (NULL::int + 1);
SELECT (SELECT 1/0) IS DISTINCT FROM NULL::int;
SELECT (SELECT 1/0) = (SELECT NULL::int);
SELECT (SELECT 1/0) = nullif(1, 2);
SELECT 1/0 = NULL::int;
SELECT (SELECT no_such_column) = NULL::int;
CREATE VIEW no_match AS SELECT a.id FROM city a JOIN city b
  ON ARRAY(SELECT x FROM (VALUES ('-Infinity'::real)) AS v(x))::integer[]
     = nullif('{NULL}'::integer[], '{NULL}'::integer[]);
SELECT * FROM no_match;
DROP VIEW no_match;
CREATE SEQUENCE calls;
SELECT nextval('calls') + NULL::bigint, NULL::bigint = nextval('calls');
SELECT nextval('calls');
DROP SEQUENCE calls;
SELECT 1 / (SELECT 0) = NULL::int;
SELECT 1 / 0 + (SELECT 1) = NULL::int;
