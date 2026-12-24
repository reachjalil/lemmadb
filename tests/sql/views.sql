-- Queries with a name: what they show, what becomes of them when a table changes, and what depends on them.
\pset null NULL
CREATE TABLE city (id int PRIMARY KEY, name varchar(20) NOT NULL, country char(2), people int, added timestamptz);
CREATE TABLE country (code char(2) PRIMARY KEY, name text);
INSERT INTO city VALUES (1, 'Oslo', 'NO', 700, '2026-01-01 00:00:00+00'), (2, 'Rome', 'IT', 2800, NULL),
  (3, 'Bergen', 'NO', 280, NULL);
INSERT INTO country VALUES ('NO', 'Norway'), ('IT', 'Italy');

CREATE VIEW big AS SELECT * FROM city WHERE people > 500;
SELECT * FROM big ORDER BY id;
SELECT b.name, big.name, public.big.id FROM big b, big WHERE b.id = big.id ORDER BY 1;
SELECT name FROM city WHERE id IN (SELECT id FROM big WHERE country = city.country) ORDER BY 1;
SELECT id FROM big AS v (a, b);
SELECT a, b FROM big AS v (a, b) ORDER BY a;
SELECT big.id FROM big AS v;
SELECT nothing FROM big;
CREATE VIEW big AS SELECT 1;
CREATE VIEW city AS SELECT 1;
CREATE VIEW city_pkey AS SELECT 1;
CREATE TABLE big (a int);
CREATE TABLE IF NOT EXISTS big (a int);
CREATE SEQUENCE big;
CREATE INDEX big ON city (id);

-- Its columns can get names of their own.
CREATE VIEW names (a, "B c") AS SELECT id, name, country FROM city;
SELECT "B c", a, country FROM names ORDER BY a;
CREATE VIEW wrong (a, b, c) AS SELECT id, name FROM city;
CREATE VIEW wrong AS SELECT id, id FROM city;
CREATE VIEW wrong (a, a) AS SELECT id, name FROM city;
CREATE VIEW wrong AS SELECT;
SELECT * FROM wrong;
DROP VIEW wrong;
CREATE VIEW wrong AS SELECT * FROM nothing;
CREATE VIEW wrong AS SELECT nothing FROM city;
CREATE VIEW wrong AS SELECT * FROM city WHERE id = $1;
CREATE VIEW kinds AS SELECT 'x' AS a, NULL AS b, 1 AS c, 2.5 AS d, name, 'y'::varchar(3) AS e, '{}'::int[] AS f FROM city;
SELECT DISTINCT pg_typeof(a), pg_typeof(b), pg_typeof(c), pg_typeof(d), pg_typeof(name), pg_typeof(e), pg_typeof(f) FROM kinds;
CREATE VIEW nameless AS SELECT 1, 'a';
CREATE VIEW nameless AS SELECT 1, count(*), max(name), now() IS NULL AS n FROM city;
SELECT * FROM nameless;

-- All kinds of queries
CREATE VIEW joined AS SELECT c.name AS city, country.name AS country FROM city c JOIN country ON country.code = c.country;
CREATE VIEW per AS SELECT country, count(*) AS n, sum(people) FROM city GROUP BY country HAVING count(*) > 0 ORDER BY 2 DESC, 1;
CREATE VIEW both AS (SELECT name FROM city UNION SELECT name FROM country ORDER BY 1 LIMIT 4);
CREATE VIEW withs AS WITH x AS (SELECT * FROM city), city AS (SELECT 1 AS one) SELECT x.id, city.one FROM x, city;
CREATE VIEW vals (n, t) AS VALUES (1, 'a'), (2, 'b');
CREATE VIEW chain AS WITH RECURSIVE n (i, name) AS (SELECT id, name::text FROM city WHERE id = 1
  UNION ALL SELECT n.i + 1, city.name FROM n JOIN city ON city.id = n.i + 1) SELECT * FROM n;
CREATE VIEW deep AS SELECT c.name, ARRAY(SELECT code FROM country WHERE code >= c.country ORDER BY 1) AS after,
    CASE WHEN c.country IN (SELECT code FROM country WHERE name LIKE 'N%') THEN 'north' ELSE 'south' END AS side
  FROM city c LEFT JOIN country k ON k.code = c.country AND EXISTS (SELECT FROM city WHERE people > (SELECT min(people) FROM city))
  GROUP BY c.id, c.name, c.country HAVING count(*) < (SELECT count(*) FROM city)
  ORDER BY (SELECT name FROM country WHERE code = c.country), c.name LIMIT (SELECT count(*) FROM country) OFFSET 0;
CREATE VIEW beside AS SELECT c.name, twice.n FROM city c CROSS JOIN LATERAL (SELECT c.people * 2 AS n) twice, generate_series(1, c.id) g WHERE g = 1;
SELECT * FROM joined ORDER BY city;
SELECT * FROM per;
SELECT * FROM both;
SELECT * FROM withs ORDER BY 1;
SELECT t FROM vals WHERE n = 2;
SELECT * FROM chain;
SELECT * FROM deep;
SELECT * FROM beside ORDER BY name;
-- A WITH hides a view, and a view sees no WITH.
WITH big AS (SELECT 'mine' AS name) SELECT * FROM big;
WITH city AS (SELECT 'mine' AS name) SELECT big.name, city.name FROM big, city ORDER BY 1;
WITH RECURSIVE n AS (SELECT 1 AS k UNION ALL SELECT chain.i + 1 FROM chain JOIN n ON chain.i = n.k WHERE k < 3) SELECT * FROM n;

-- A view goes on to show what it did, whatever a table gets, and whatever that and its columns are called.
CREATE VIEW onbig AS SELECT *, upper(name) AS loud FROM big;
INSERT INTO city VALUES (4, 'Milan', 'IT', 1300, NULL);
ALTER TABLE city ADD COLUMN mayor text DEFAULT 'm';
ALTER TABLE city RENAME COLUMN name TO title;
ALTER TABLE city RENAME TO "The town";
ALTER TABLE country RENAME TO land;
ALTER VIEW big RENAME COLUMN name TO called;
ALTER VIEW big RENAME TO large;
SELECT * FROM large ORDER BY id;
SELECT * FROM onbig ORDER BY id;
SELECT * FROM joined ORDER BY city;
SELECT * FROM deep;
SELECT * FROM withs ORDER BY 1;
ALTER TABLE land RENAME TO country;
ALTER TABLE "The town" RENAME TO city;
ALTER TABLE city RENAME title TO name;
ALTER VIEW large RENAME TO big;
ALTER VIEW big RENAME called TO name;
ALTER VIEW big RENAME name TO id;
ALTER VIEW big RENAME nothing TO c;
ALTER VIEW city RENAME TO town;
ALTER VIEW nothing RENAME TO town;
ALTER VIEW IF EXISTS nothing RENAME TO town;
ALTER INDEX big RENAME TO town;
ALTER SEQUENCE big RESTART;
ALTER VIEW big OWNER TO postgres;

-- The same for joins that go by the names of columns
CREATE TABLE a (id int, x int);
CREATE TABLE b (id int, y int);
INSERT INTO a VALUES (1, 1), (2, 2);
INSERT INTO b VALUES (1, 10), (3, 30);
CREATE VIEW ab AS SELECT * FROM a NATURAL FULL JOIN b;
CREATE VIEW using_id AS SELECT id, a.id AS own, y FROM a LEFT JOIN b USING (id);
CREATE VIEW outer_x AS SELECT id, (SELECT x FROM b WHERE b.id = a.id) AS x FROM a;
ALTER TABLE a ADD COLUMN y int DEFAULT 5;
ALTER TABLE b ADD COLUMN x int DEFAULT 6;
ALTER TABLE a RENAME COLUMN id TO key;
ALTER TABLE b RENAME TO c;
SELECT * FROM ab ORDER BY id;
SELECT * FROM using_id ORDER BY id;
SELECT * FROM outer_x ORDER BY id;
ALTER TABLE a DROP COLUMN y;
ALTER TABLE a DROP COLUMN x;
ALTER TABLE c DROP COLUMN x, DROP COLUMN id;
SELECT * FROM ab ORDER BY id;

-- What a view uses can't go away without it.
ALTER TABLE city DROP COLUMN mayor;
ALTER TABLE city DROP COLUMN people;
ALTER TABLE city DROP CONSTRAINT city_pkey;
DROP TABLE city;
DROP TABLE city, country;
DROP TABLE a, c;
DROP TABLE a, c CASCADE;
DROP VIEW big;
DROP VIEW big, onbig;
ALTER TABLE country DROP COLUMN name CASCADE;
SELECT name FROM both;
CREATE VIEW grouped AS SELECT id, name, count(*) FROM city GROUP BY id;
ALTER TABLE city ADD PRIMARY KEY (id);
CREATE VIEW grouped AS SELECT id, name, count(*) FROM city GROUP BY id;
SELECT * FROM grouped ORDER BY id;
ALTER TABLE city DROP CONSTRAINT city_pkey;
ALTER TABLE city DROP CONSTRAINT IF EXISTS city_pkey CASCADE;
SELECT * FROM grouped;
DROP TABLE city CASCADE;
SELECT * FROM names;
DROP TABLE vals;
DROP INDEX vals;
DROP SEQUENCE vals;
DROP VIEW country;
DROP VIEW nothing;
DROP VIEW IF EXISTS nothing, vals;
CREATE TABLE s1 (id serial, a int);
CREATE TABLE s2 (id int DEFAULT nextval('s1_id_seq'));
CREATE VIEW on_s1 AS SELECT id FROM s1;
CREATE VIEW on_both AS SELECT s1.a FROM s1, s2;
DROP TABLE s1;
ALTER TABLE s1 DROP COLUMN id;
ALTER TABLE s1 DROP COLUMN id CASCADE;
DROP TABLE s1, s2;
DROP TABLE s1, s2 CASCADE;

-- OR REPLACE can add columns, and changes nothing about the old ones.
CREATE TABLE t (id int PRIMARY KEY, a int, b text);
INSERT INTO t VALUES (1, 10, 'x'), (2, 20, 'y');
CREATE OR REPLACE VIEW low AS SELECT id, a FROM t;
CREATE VIEW mid AS SELECT * FROM low;
CREATE VIEW top AS SELECT sum(a) FROM mid;
CREATE OR REPLACE VIEW low AS SELECT id, a * 2 AS a, b FROM t;
SELECT * FROM low ORDER BY id;
SELECT * FROM mid ORDER BY id;
SELECT * FROM top;
CREATE OR REPLACE VIEW low AS SELECT id, a FROM t;
CREATE OR REPLACE VIEW low AS SELECT id, a AS c, b FROM t;
CREATE OR REPLACE VIEW low AS SELECT id, b AS a, b FROM t;
CREATE OR REPLACE VIEW low (id, a, b, c) AS SELECT *, 5 FROM t;
CREATE OR REPLACE VIEW t AS SELECT 1;
CREATE OR REPLACE VIEW t_pkey AS SELECT 1;
CREATE TABLE more (a int);
CREATE VIEW on_more AS SELECT * FROM more;
ALTER TABLE more ALTER a TYPE bigint;
DROP VIEW on_more;
ALTER TABLE more ALTER a TYPE bigint, ADD COLUMN b int;
CREATE VIEW on_more AS SELECT a FROM more;
ALTER TABLE more ALTER b TYPE bigint, ADD COLUMN c int;
ALTER TABLE more DROP COLUMN b, DROP COLUMN a CASCADE;

-- In transactions, and for statements that are prepared
PREPARE show (int) AS SELECT a FROM low WHERE id = $1;
EXECUTE show (2);
CREATE OR REPLACE VIEW low AS SELECT id, a * 3 AS a, b, 5 AS c FROM t;
EXECUTE show (2);
ALTER TABLE t RENAME COLUMN a TO z;
EXECUTE show (2);
BEGIN;
CREATE VIEW mine AS SELECT id FROM low;
SAVEPOINT s;
ALTER TABLE t RENAME TO u;
DROP VIEW top;
CREATE VIEW top AS SELECT count(*) FROM u, mine;
SELECT * FROM top;
ROLLBACK TO s;
SELECT * FROM top;
SELECT count(*) FROM mine;
DROP TABLE t CASCADE;
EXECUTE show (2);
ROLLBACK;
SELECT * FROM mine;
SELECT * FROM top;
EXECUTE show (2);
DROP VIEW low CASCADE;
EXECUTE show (2);

-- Times mean what they did for whoever made the view.
SET timezone = 'America/New_York';
SET datestyle = 'ISO, DMY';
CREATE TABLE visit (id int, at timestamptz);
INSERT INTO visit VALUES (1, '02/01/2026'), (2, '03/01/2026 12:00');
CREATE VIEW late AS SELECT id, at > '02/01/2026' AS later, '04/05/2026'::date AS day, '02/01/2026'::text AS text,
  (SELECT count(*) FROM visit WHERE at BETWEEN '01/01/2026' AND '02/01/2026') AS n FROM visit;
SELECT * FROM late ORDER BY id;
SET timezone = 'UTC';
SET datestyle = 'ISO, MDY';
SELECT * FROM late ORDER BY id;
CREATE VIEW early AS SELECT '04/05/2026'::date AS day, '04/05/2026 12:00'::timestamptz AS at, '-1 2:03'::interval AS ago;
SET timezone = 'Asia/Tokyo';
SET datestyle = 'ISO, DMY';
SET intervalstyle = 'sql_standard';
SELECT * FROM early;
SELECT * FROM late ORDER BY id;
RESET intervalstyle;
SET timezone = 'UTC';
SET datestyle = 'ISO, MDY';

-- The row of a subquery is one that the view knows.
CREATE TABLE paper (id int, text text, about jsonb);
INSERT INTO paper VALUES (1, 'a', '{"by": {"name": "Ada"}, "tags": [1, 2]}'), (2, 'b', NULL);
CREATE VIEW papers AS SELECT to_jsonb(p) AS row, p.about -> 'by' ->> 'name' AS name, about @> '{"tags": [2]}' AS tagged,
  json_build_object('id', id, 'first', about #> '{tags,0}') AS made FROM (SELECT * FROM paper) AS p;
SELECT * FROM papers ORDER BY name;
ALTER TABLE paper RENAME text TO title;
ALTER TABLE paper ADD more int DEFAULT 1;
SELECT * FROM papers ORDER BY name;
SELECT to_jsonb(papers) FROM papers ORDER BY name;
DROP VIEW papers;

-- A schema says which table is meant, unless that has an alias.
CREATE TABLE near (id int);
CREATE TABLE far (id int);
INSERT INTO near VALUES (1), (2);
INSERT INTO far VALUES (3);
CREATE VIEW one_name AS SELECT public.near.*, (SELECT public.near.id + public.far.id FROM far) AS both_of_them FROM near;
SELECT * FROM one_name ORDER BY 1;
CREATE VIEW one_name AS SELECT public.near.id FROM near AS near;
CREATE VIEW one_name AS SELECT public.near.id FROM far AS near;
CREATE VIEW one_name AS SELECT public.far.* FROM near;
DROP TABLE near, far CASCADE;

-- A key on a column that came later
CREATE TABLE grown (a int, b int);
INSERT INTO grown VALUES (1, 2), (1, 3), (2, 4);
CREATE VIEW counted AS SELECT a, count(*) FROM grown GROUP BY a;
ALTER TABLE grown ADD id serial PRIMARY KEY;
SELECT * FROM counted ORDER BY a;
CREATE VIEW by_key AS SELECT id, a, b, count(*) FROM grown GROUP BY id;
SELECT * FROM by_key ORDER BY id;
ALTER TABLE grown DROP CONSTRAINT grown_pkey;
ALTER TABLE grown DROP CONSTRAINT grown_pkey CASCADE;
ALTER TABLE grown ADD PRIMARY KEY (id, b);
SELECT * FROM counted ORDER BY a;
DROP TABLE grown CASCADE;

-- Nobody writes to these.
CREATE VIEW v1 AS SELECT DISTINCT id FROM t;
CREATE VIEW v2 AS SELECT id, count(*) FROM t GROUP BY id;
CREATE VIEW v3 AS SELECT count(*) FROM t;
CREATE VIEW v4 AS SELECT 1 AS one FROM t HAVING count(*) > 0;
CREATE VIEW v5 AS SELECT id FROM t UNION SELECT id FROM t;
CREATE VIEW v6 AS SELECT id FROM t LIMIT 1;
CREATE VIEW v7 AS WITH x AS (SELECT id FROM t) SELECT * FROM x;
CREATE VIEW v8 AS SELECT t.id FROM t JOIN t AS u USING (id);
CREATE VIEW v9 AS SELECT * FROM v3;
\set VERBOSITY terse
INSERT INTO v1 VALUES (1);
UPDATE v2 SET id = 1;
DELETE FROM v3;
INSERT INTO v4 VALUES (1);
UPDATE v5 SET id = 1;
DELETE FROM v6;
INSERT INTO v7 DEFAULT VALUES;
WITH x AS (SELECT 1) UPDATE v8 SET id = 1 WHERE id IN (SELECT * FROM x);
DELETE FROM v9 WHERE count = 1 RETURNING *;
\set VERBOSITY verbose
TRUNCATE v1;
TRUNCATE t, v1;
CREATE INDEX ON v1 (id);
CREATE SEQUENCE own OWNED BY v1.id;
SELECT nextval('v1');

-- What the catalog says
CREATE VIEW full_one AS SELECT * FROM visit, LATERAL (SELECT 1.5::numeric(5, 2) AS n, '{a}'::char(3)[] AS c) AS x;
SELECT relname, relkind, relam, relfilenode = 0 AS fileless, relhasindex, relnatts, relchecks, relreplident FROM pg_class
WHERE relname IN ('visit', 'late', 'full_one') ORDER BY relname COLLATE "C";
SELECT attnum, attname, format_type(atttypid, atttypmod), attndims, attnotnull, atthasdef FROM pg_attribute
WHERE attrelid = 'full_one'::regclass AND attnum > 0 ORDER BY attnum;
SELECT schemaname, viewname, viewowner FROM pg_views WHERE viewname IN ('late', 'full_one', 'visit') ORDER BY 2;
SELECT schemaname FROM pg_views WHERE viewname = 'pg_tables';
SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY 1;
SELECT pg_get_viewdef('late'::regclass) IS NULL AS late, pg_get_viewdef('visit'::regclass, true) IS NULL AS visit;
SELECT pg_get_viewdef('late') IS NULL AS late, pg_get_viewdef('public.visit', true) IS NULL AS visit;
SELECT pg_get_viewdef('nobody');
CREATE VIEW tables AS SELECT c.relname, pg_class.relkind FROM pg_class c JOIN pg_catalog.pg_class USING (oid)
WHERE pg_class.relnamespace = 'public'::regnamespace;
SELECT * FROM tables WHERE relname IN ('tables', 'visit', 't_pkey') ORDER BY 1;
CREATE VIEW pg_class AS SELECT 1 AS a;
SELECT a, relname FROM public.pg_class AS mine, pg_class WHERE relname = 'visit';
DROP VIEW public.pg_class;
DROP TABLE visit, t CASCADE;
DROP TABLE more, country;
