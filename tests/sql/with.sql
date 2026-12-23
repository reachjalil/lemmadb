-- WITH: queries that have a name, and queries that go on with their own rows.

CREATE TABLE staff (id int PRIMARY KEY, name text, boss int);
CREATE TABLE note (id int, says text);
CREATE INDEX staff_boss ON staff (boss);
INSERT INTO staff VALUES (1, 'Ada', NULL), (2, 'Bo', 1), (3, 'Cy', 1), (4, 'Di', 3), (5, 'Ed', 4), (6, 'Flo', 9);

-- Each query sees those before it, and what stands behind them sees all, also in its subqueries.
WITH one AS (SELECT 1) SELECT * FROM one;
WITH lead AS (SELECT DISTINCT boss AS id FROM staff), named AS (SELECT s.* FROM staff s JOIN lead ON lead.id = s.id)
    SELECT name, (SELECT count(*) FROM lead) FROM named ORDER BY id;
WITH x AS MATERIALIZED (SELECT 1 AS a), y AS NOT MATERIALIZED (SELECT a + 1 AS b FROM x) SELECT * FROM x, y;
WITH team AS (SELECT boss, count(*) AS size FROM staff GROUP BY boss)
    SELECT name, (SELECT size FROM team WHERE team.boss = staff.id) FROM staff ORDER BY id;
WITH x AS (VALUES (1, 'a'), (2, 'b')) SELECT * FROM x WHERE column1 = 2;
WITH x AS (SELECT 1 AS a) SELECT a FROM x UNION ALL SELECT a + 1 FROM x ORDER BY a DESC LIMIT 5;
WITH x AS (SELECT 1 AS a) VALUES ((SELECT a FROM x)), (2);
WITH x AS (SELECT 'a' AS t, NULL AS n) SELECT t || 'b', pg_typeof(t), pg_typeof(n) FROM x;

-- Other names for its columns, or for the first of them
WITH x (p, q) AS (SELECT id, name FROM staff) SELECT p, x.q FROM x ORDER BY 1 LIMIT 2;
WITH x (p) AS (SELECT id, name FROM staff) SELECT * FROM x ORDER BY 1 LIMIT 1;
WITH x (p, q, r) AS (SELECT id, name FROM staff) SELECT * FROM x;
WITH x (p, p) AS (SELECT id, name FROM staff) SELECT p FROM x;
WITH x AS (SELECT 1 AS a) SELECT * FROM x AS y (b), x;
WITH x AS (SELECT 1 AS a) SELECT x.a FROM x AS y;

-- It runs once, however often it is read, and not at all if nobody reads it.
WITH x AS (SELECT gen_random_uuid() AS u) SELECT a.u = b.u, a.u = (SELECT u FROM x) FROM x a, x b;
WITH x AS NOT MATERIALIZED (SELECT gen_random_uuid() AS u) SELECT a.u = b.u FROM x a, x b;
WITH x AS (SELECT id / 0 FROM staff) SELECT 1;
WITH x AS (SELECT nope) SELECT 1;

-- A name means the nearest query that has it, and then a table. With a schema it is always the table.
WITH staff AS (SELECT name FROM staff WHERE id = 1) SELECT * FROM staff;
WITH staff AS (SELECT 7 AS n) SELECT n, s.id FROM staff, public.staff AS s WHERE s.id < 3 ORDER BY 2;
WITH x AS (SELECT 1 AS a), y AS (WITH x AS (SELECT a + 1 AS a FROM x) SELECT a FROM x) SELECT * FROM y, x;
SELECT * FROM (WITH x AS (SELECT 1 AS a) SELECT * FROM x) AS q, x;
WITH x AS (SELECT * FROM y), y AS (SELECT 1) SELECT * FROM x;
WITH x AS (SELECT * FROM x) SELECT * FROM x;
WITH x AS (SELECT 1), x AS (SELECT 2) SELECT * FROM x;

-- Where one can stand
WITH x AS (SELECT 1) (SELECT * FROM x);
WITH x AS (SELECT 1) (SELECT 5 ORDER BY 1) LIMIT 1;
WITH x AS (SELECT 1) (WITH y AS (SELECT 2) SELECT * FROM x, y);
SELECT 1 UNION (WITH x AS (SELECT 2 AS a) SELECT a FROM x) ORDER BY 1;
SELECT 1 UNION WITH x AS (SELECT 2 AS a) SELECT a FROM x;
SELECT id, (WITH x AS (SELECT 1 AS a) SELECT a + id FROM x), id IN (WITH x AS (SELECT 1 AS a) SELECT a FROM x) FROM staff WHERE id < 3;
WITH x AS () SELECT 1;
WITH x AS (SELECT 1);
WITH x AS (SELECT 1), SELECT 1;
WITH x AS (SELECT 1) CREATE TABLE q (a int);

-- Before a statement that writes. All of it sees the rows from before.
WITH x AS (SELECT id, name FROM staff WHERE boss = 1) INSERT INTO note SELECT * FROM x RETURNING *, (SELECT count(*) FROM x);
WITH x AS (SELECT 7 AS a) INSERT INTO note VALUES ((SELECT a FROM x), 'seven') RETURNING *;
INSERT INTO note WITH x AS (SELECT 8 AS a) SELECT a, 'eight' FROM x RETURNING *;
WITH x AS (SELECT 1 AS a) INSERT INTO note WITH x AS (SELECT a + 8 AS a FROM x) SELECT a, 'nine' FROM x RETURNING *;
WITH most AS (SELECT max(id) AS id, count(*) AS n FROM note) UPDATE note SET says = (SELECT n FROM most) || ' notes',
    id = id + 1 WHERE id = (SELECT id FROM most) RETURNING *, (SELECT id FROM most);
WITH x AS (SELECT id FROM note) DELETE FROM note WHERE id IN (SELECT id + 1 FROM x) RETURNING *, (SELECT count(*) FROM x);
WITH note AS (SELECT 2 AS id) DELETE FROM note WHERE id = 7 RETURNING *;
WITH x AS (SELECT 1 AS id) DELETE FROM x;
SELECT * FROM note ORDER BY id;

-- A recursive query begins with some rows, and then reads its own last ones until there are no new ones.
WITH RECURSIVE t (n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM t WHERE n < 5) SELECT * FROM t;
WITH RECURSIVE t (n) AS (VALUES (1), (10) UNION ALL SELECT n + 1 FROM t WHERE n < 13 AND n <> 3) SELECT * FROM t;
WITH RECURSIVE t AS (SELECT 0 AS a, 1 AS b UNION ALL SELECT b, a + b FROM t WHERE b < 50) SELECT a FROM t;
WITH RECURSIVE under (id, name, depth, path) AS (SELECT id, name, 0, name FROM staff WHERE id = 1
    UNION ALL SELECT s.id, s.name, depth + 1, path || ' > ' || s.name FROM staff s JOIN under ON s.boss = under.id)
    SELECT * FROM under ORDER BY id;
WITH RECURSIVE above AS (SELECT * FROM staff WHERE name = 'Ed' UNION ALL SELECT staff.* FROM above, staff WHERE staff.id = above.boss)
    SELECT name FROM above ORDER BY id;
WITH RECURSIVE t (id, boss, x, y) AS (SELECT id, boss, 0, 0 FROM staff WHERE id = 5
    UNION ALL SELECT * FROM (SELECT id, boss FROM staff) AS s JOIN (SELECT id, boss FROM t) AS u ON s.id = u.boss) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT staff.id FROM t LEFT JOIN staff ON boss = n WHERE n < 5) SELECT * FROM t ORDER BY 1;
WITH RECURSIVE t (id, n) AS (SELECT id, 1 FROM staff UNION ALL SELECT b.id, n + 1 FROM staff a JOIN t ON a.id = t.id
    LEFT JOIN staff b ON b.boss = a.id AND t.id > 1 WHERE n < 3) SELECT * FROM t ORDER BY n, id;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 9 AND EXISTS (SELECT FROM staff WHERE id = n)) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 3) SELECT a.n, b.n, (SELECT count(*) FROM t) FROM t a JOIN t b ON a.n = b.n + 1;

-- With UNION, a row that is there already isn't new. So one that goes in a circle ends too.
WITH RECURSIVE t (n) AS (SELECT 1 UNION SELECT (n + 1) % 3 FROM t) SELECT * FROM t;
WITH RECURSIVE t (n) AS (VALUES (1), (1), (2) UNION SELECT n FROM t) SELECT * FROM t;
WITH RECURSIVE t (n) AS (VALUES (1.0) UNION SELECT 1.00 FROM t) SELECT * FROM t;

-- Nobody has to come to its end.
WITH RECURSIVE t (n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM t) SELECT * FROM t LIMIT 3;
WITH RECURSIVE t (n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM t) SELECT (SELECT n FROM t WHERE n > 3 LIMIT 1), EXISTS (SELECT FROM t);
WITH RECURSIVE t (n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM t) SELECT 1;

-- What its parts can be. Only the last one can read its rows.
WITH RECURSIVE t AS (SELECT 1 AS n) SELECT * FROM t;
WITH RECURSIVE t AS (SELECT 1 AS n UNION ALL SELECT 2) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT n + 2 FROM t WHERE n < 5) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL (SELECT n + 1 FROM t WHERE n < 5 UNION ALL SELECT 9)) SELECT * FROM t LIMIT 5;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL (SELECT n + 1 FROM t WHERE n < 4 ORDER BY 1 LIMIT 1)) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT DISTINCT n + 1 FROM t WHERE n < 4 GROUP BY n) SELECT * FROM t;
WITH RECURSIVE t (n) AS (WITH x AS (SELECT 1 AS a) SELECT a FROM x UNION ALL SELECT n + a FROM t, x WHERE n < 3) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 3), u (m) AS (SELECT n FROM t UNION ALL SELECT m * 10 FROM u WHERE m < 100)
    SELECT * FROM u;
WITH RECURSIVE t (n) AS (SELECT n + 1 FROM t) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 EXCEPT SELECT n FROM t) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT n + 1 FROM t UNION ALL SELECT 1) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t UNION ALL SELECT n + 2 FROM t WHERE n < 5) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT a.n + 1 FROM t a, t b WHERE a.n < 5) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < (SELECT max(n) FROM t)) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT id FROM staff LEFT JOIN t ON id = n) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL (SELECT 5 INTERSECT ALL SELECT n FROM t)) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL (SELECT 5 EXCEPT SELECT n FROM t)) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT max(n) + 1 FROM t WHERE n < 4) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 4 ORDER BY 1) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t LIMIT 4) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t OFFSET 4) SELECT * FROM t;

-- The first parts decide the types. Without RECURSIVE its name means something else.
WITH RECURSIVE t (n) AS (SELECT 'a' UNION ALL SELECT n || 'b' FROM t WHERE length(n) < 4) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT NULL UNION ALL SELECT 'x' FROM t WHERE n IS NULL) SELECT n, pg_typeof(n) FROM t;
WITH RECURSIVE t (n) AS (SELECT 1::bigint UNION ALL SELECT 2 FROM t WHERE n < 2) SELECT n, pg_typeof(n) FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1.5 FROM t WHERE n < 5) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 'a'::varchar(3) UNION ALL SELECT n || 'b' FROM t WHERE length(n) < 4) SELECT * FROM t;
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1, 5 FROM t WHERE n < 5) SELECT * FROM t;
WITH RECURSIVE t (n, m) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 5) SELECT * FROM t;
WITH RECURSIVE staff (n) AS (SELECT id FROM staff UNION ALL SELECT n + 1 FROM staff WHERE n < 3) SELECT * FROM staff;
WITH RECURSIVE staff AS (SELECT id FROM public.staff WHERE id < 3) SELECT * FROM staff ORDER BY id;
WITH t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 5) SELECT * FROM t;

-- Statements that write can have one too.
WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 3) INSERT INTO note SELECT n, 'note ' || n FROM t RETURNING *;
WITH RECURSIVE under (id) AS (SELECT 3 UNION ALL SELECT staff.id FROM staff JOIN under ON boss = under.id)
    DELETE FROM staff WHERE id IN (SELECT id FROM under) RETURNING name;

-- A table can be made of one.
CREATE TABLE few AS WITH low AS (SELECT * FROM staff WHERE id < 3) SELECT name, boss FROM low;
SELECT * FROM few ORDER BY name;
CREATE TABLE steps (n) AS WITH RECURSIVE t (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 3) SELECT n, -n AS m FROM t;
SELECT * FROM steps ORDER BY n;
CREATE TABLE none AS (WITH t (n) AS (VALUES (1, 'a')) SELECT * FROM t) WITH NO DATA;
SELECT * FROM none;
CREATE TABLE few AS WITH t AS (SELECT 1) SELECT * FROM t;
CREATE TABLE wrong AS WITH t (n, m) AS (SELECT 1) SELECT * FROM t;
WITH t AS (SELECT 1) CREATE TABLE wrong AS SELECT * FROM t;
