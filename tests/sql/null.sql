-- NULL means unknown: what follows from it, and where it counts as a value.

-- A comparison with NULL is unknown, even with itself. IS DISTINCT FROM always knows.
SELECT NULL = NULL, 1 = NULL, 1 <> NULL, NULL IS NULL, 1 IS NOT NULL;
SELECT 1 IS DISTINCT FROM NULL, NULL IS DISTINCT FROM NULL, 1 IS NOT DISTINCT FROM 1;

-- AND, OR and NOT over true, false and unknown.
CREATE TABLE truth (p boolean);
INSERT INTO truth VALUES (true), (false), (NULL);
SELECT a.p AS a, b.p AS b, a.p AND b.p AS "and", a.p OR b.p AS "or", NOT a.p AS "not a"
  FROM truth a CROSS JOIN truth b ORDER BY a.p, b.p;
SELECT p, p IS TRUE, p IS NOT TRUE, p IS FALSE, p IS NOT FALSE, p IS NULL FROM truth ORDER BY p;

-- IN is a chain of ORs, and NOT IN a chain of ANDs. So one NULL in the list and NOT IN is never true.
SELECT 1 IN (1, NULL), 1 IN (2, NULL), 1 NOT IN (1, NULL), 1 NOT IN (2, NULL), 1 NOT IN (2, 3), NULL IN (1, 2);
SELECT 5 BETWEEN 1 AND NULL, 5 BETWEEN 9 AND NULL, 5 NOT BETWEEN 9 AND NULL;

-- WHERE keeps a row if the condition is true, so a condition and its opposite can both lose one.
CREATE TABLE box (id int, weight int);
INSERT INTO box VALUES (1, 10), (2, 20), (3, NULL);
SELECT id FROM box WHERE weight = 10 ORDER BY id;
SELECT id FROM box WHERE NOT weight = 10 ORDER BY id;
SELECT id FROM box WHERE weight = NULL;
SELECT id FROM box WHERE weight IS NULL;
SELECT id FROM box WHERE weight <> 10 OR weight IS NULL ORDER BY id;

-- Arithmetic and || give NULL if either side is one.
SELECT id, weight + 1, 'weighs ' || weight, -weight FROM box ORDER BY id;
SELECT coalesce(NULL, NULL, 3), coalesce(NULL, 'none'), nullif(1, 1), nullif(1, 2), nullif(NULL, 1);
SELECT CASE NULL WHEN NULL THEN 'equal' ELSE 'not equal' END, CASE WHEN NULL THEN 'true' ELSE 'not true' END;

-- Aggregates leave NULLs out, and count(*) counts rows.
SELECT count(*), count(weight), sum(weight), min(weight), max(weight) FROM box;
SELECT count(weight), sum(weight), min(weight) FROM box WHERE weight IS NULL;

-- DISTINCT and GROUP BY take all NULLs as one value.
INSERT INTO box VALUES (4, NULL), (5, 20);
SELECT DISTINCT weight FROM box ORDER BY weight;
SELECT weight, count(*) FROM box GROUP BY weight ORDER BY weight;

-- A unique column takes any number of them.
CREATE TABLE badge (code int UNIQUE);
INSERT INTO badge VALUES (NULL), (NULL), (7);
INSERT INTO badge VALUES (7);
SELECT * FROM badge ORDER BY code NULLS FIRST;
