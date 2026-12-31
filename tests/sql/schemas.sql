-- The schema in front of a table, a column, a type or a function. There is only `public`, and PostgreSQL's own.
CREATE TABLE public.t (id int PRIMARY KEY, n int, s varchar(5));
CREATE TABLE "public"."u" (id int PRIMARY KEY, t int);
INSERT INTO public.t VALUES (1, 10, 'a'), (2, 20, 'b');
INSERT INTO u VALUES (1, 1), (2, 2), (3, NULL);

-- Prisma writes every column like this.
SELECT "public"."t"."id", "public"."t"."n" FROM "public"."t" WHERE ("public"."t"."id" = 1 AND 1=1) LIMIT 1 OFFSET 0;
SELECT public.t.id, public.t.* FROM public.t WHERE public.t.id = 1;
SELECT public.t.id FROM t ORDER BY public.t.id DESC;
SELECT t.id AS n FROM public.t ORDER BY public.t.n DESC;
SELECT public.t.n, count(*) FROM t GROUP BY public.t.n HAVING count(public.t.id) > 0 ORDER BY t.n;
SELECT t.n, count(*) FROM t GROUP BY n ORDER BY public.t.n;
SELECT public.t.id, public.u.* FROM public.t JOIN public.u ON public.t.id = public.u.t ORDER BY 1;
UPDATE t SET n = public.t.n + 1 WHERE public.t.id = 1 RETURNING public.t.id, public.t.*;
UPDATE public.t SET n = t.n + 1 WHERE public.t.id = 1 RETURNING t.id, public.t.n;
INSERT INTO public.t VALUES (1, 1) ON CONFLICT (id)
  DO UPDATE SET n = public.t.n + excluded.n WHERE public.t.id > 0 RETURNING public.t.*, public.t.id;
DELETE FROM public.t WHERE public.t.id = 2 RETURNING public.t.n;
INSERT INTO public.t VALUES (2, 20) RETURNING "public"."t"."s" IS NULL;

-- A subquery finds the table of the query around it, past others that only have its name.
SELECT * FROM t WHERE EXISTS (SELECT 1 FROM u WHERE public.u.t = public.t.id AND u.id = 1);
SELECT * FROM t WHERE EXISTS (SELECT 1 FROM u t WHERE t.t = public.t.id AND t.id = 1);
SELECT (SELECT public.t.n FROM (SELECT 5 AS n) AS t) FROM t ORDER BY 1;
SELECT (SELECT public.t.n FROM t AS x LIMIT 1) FROM t ORDER BY 1;
SELECT (SELECT t.n FROM (SELECT 5 AS n) AS t) FROM t ORDER BY 1;

-- It means a table under its own name, and nothing that is only called so here.
SELECT a.id, public.t.id FROM t a, t ORDER BY 1, 2;
SELECT public.t.id FROM t a;
SELECT public.t.* FROM t a, u;
SELECT public.a.id FROM t a;
SELECT public.a.* FROM t a;
SELECT public.t.id FROM (SELECT 1 AS id) AS t;
SELECT public.t.* FROM (SELECT 1 AS id) AS t;
SELECT public.t.id FROM (VALUES (1)) AS t (id);
SELECT public.t.t FROM generate_series(1, 2) AS t;
SELECT public.generate_series.generate_series FROM generate_series(1, 2);
SELECT public.t.id FROM u;
SELECT public.t.* FROM u;
SELECT public.t.id;
SELECT public.t.*;
SELECT nothing.t.id FROM t;
SELECT nothing.t.* FROM t;
SELECT pg_catalog.t.id FROM t;
SELECT nothing.t.id FROM t a;
SELECT public.t.x FROM t;
SELECT public.t FROM t;
UPDATE public.t AS a SET n = public.t.n + 1;
UPDATE t SET n = 1 WHERE public.t.x = 1;
DELETE FROM t AS a WHERE public.t.id = 2;
INSERT INTO t VALUES (1, 1) ON CONFLICT (id) DO UPDATE SET n = public.excluded.n;
INSERT INTO t AS a VALUES (1, 1) ON CONFLICT (id) DO UPDATE SET n = public.t.n;
INSERT INTO t AS a VALUES (1, 1) ON CONFLICT (id) DO NOTHING RETURNING public.t.n;

-- A relation that isn't there is called as it was written, but not one that is dropped.
SELECT 1 FROM public.nothing;
SELECT 1 FROM t JOIN "public"."nothing" AS n ON true;
INSERT INTO public.nothing VALUES (1);
UPDATE public.nothing SET a = 1;
DELETE FROM public.nothing;
CREATE INDEX ON public.nothing (a);
VACUUM public.nothing;
DROP TABLE public.nothing;
DROP TABLE IF EXISTS public.nothing;
DROP INDEX public.nothing;
CREATE TABLE public.t (a int);
INSERT INTO public.t (x) VALUES (1);
SELECT 1 FROM public.pg_class;
SELECT 1 FROM pg_catalog.t;
SELECT id FROM t JOIN information_schema.u USING (id);

-- Types
SELECT 1::pg_catalog.int4, '1'::"pg_catalog"."varchar"(3), pg_catalog.int8 '1';
SELECT CAST('sad'::text AS public.mood);
SELECT CAST('sad'::text AS "public"."mood");
SELECT public.mood 'sad';
SELECT 1::public.int4;
SELECT 1::pg_catalog.mood;
CREATE TABLE x (a public.mood);

-- Functions
SELECT pg_catalog.lower('A'), "pg_catalog"."upper"('a'), pg_catalog.count(*);
SELECT pg_catalog.lower('A', 1);
SELECT pg_catalog.nothing(1);
SELECT pg_catalog.coalesce(1, 2);
SELECT public.lower('A');
SELECT public.count(1);
SELECT public.uuid_generate_v4();
SELECT pg_catalog.current_date;

-- In front of a schema the name of the database can stand, and no other one. dbt writes its tables like this.
CREATE TABLE postgres.public.c (a int CHECK (postgres.public.c.a > 0), b postgres.pg_catalog.int4);
INSERT INTO "postgres"."public"."c" VALUES (1, 2), (2, 3) RETURNING "postgres"."public"."c"."a";
SELECT postgres.public.c.b, postgres.public.c.*, public.c.a, c.a FROM postgres.public.c ORDER BY postgres.public.c.a;
SELECT postgres.pg_catalog.lower('A'), postgres.pg_catalog.count(*) FROM t WHERE EXISTS
  (SELECT 1 FROM c AS t WHERE t.a = postgres.public.t.id);
UPDATE postgres.public.c SET b = postgres.public.c.b + 1 WHERE postgres.public.c.a = 1 RETURNING postgres.public.c.*;
DELETE FROM postgres.public.c WHERE postgres.public.c.a = 2;
CREATE INDEX c_b ON postgres.public.c (b);
ALTER TABLE postgres.public.c RENAME TO d;
TRUNCATE postgres.public.d;
DROP INDEX postgres.public.c_b;
DROP TABLE postgres.public.d;
DROP TABLE IF EXISTS postgres.public.d;
SELECT * FROM postgres.public.d;
SELECT postgres.public.t.id FROM t AS a;
SELECT postgres.nothing.t.id FROM t;
SELECT postgres.public.t.x FROM t;
SELECT * FROM shop.public.t;
SELECT * FROM "Postgres".public.t;
SELECT shop.public.t.id FROM t;
SELECT shop.public.t.* FROM t;
SELECT shop.pg_catalog.lower('A');
SELECT a.shop.pg_catalog.lower('A');
SELECT postgres.pg_catalog.int4 '1';
SELECT shop.pg_catalog.int4 '1';
SELECT 1::shop.pg_catalog.int4;
SELECT CAST(42 AS shop.public.t);
SELECT 1::shop.public.t[];
SELECT 1::a.shop.public.t;
SELECT 1::nosuch.t;
SELECT nosuch.f(1);
SELECT * FROM extensions.f(1);
SELECT 1::information_schema.nosuch;
SELECT 'a' COLLATE shop.pg_catalog."C";
CREATE TABLE c (a shop.public.t);
ALTER TABLE t ALTER COLUMN id TYPE shop.public.t;
INSERT INTO shop.public.t VALUES (1);
UPDATE shop.public.t SET n = 1;
DELETE FROM shop.public.t;
CREATE TABLE shop.public.x (a int);
SELECT * FROM a.shop.public.t;
SELECT a.shop.public.t.id FROM t;
SELECT a.shop.public.t.* FROM t;
SELECT shop.public.t.;
SELECT shop.public.;

-- A definition keeps its meaning.
CREATE TABLE c (a int CHECK (public.c.a > 0) DEFAULT pg_catalog.length('abc'), CHECK (c.a < 10));
INSERT INTO c VALUES (0);
INSERT INTO c DEFAULT VALUES RETURNING public.c.a;
CREATE INDEX ON public.c (a);
ALTER TABLE public.c RENAME TO d;
ALTER TABLE public.d ADD CHECK (public.d.a <> 4), ALTER a TYPE bigint USING public.d.a + 1;
ALTER TABLE public.d ALTER a TYPE bigint USING public.d.a - 1, ADD UNIQUE (a);
INSERT INTO public.d VALUES (0);
INSERT INTO public.d VALUES (4);
SELECT public.d.a FROM public.d;
ALTER TABLE public.nothing ADD COLUMN a int;
ALTER TABLE IF EXISTS public.nothing ADD COLUMN a int;
TRUNCATE public.d, public.nothing;
TRUNCATE public.d;
DROP TABLE public.d, public.t, u;

-- There is only `public`, and it is there already. Tools that keep a history of their changes send the first of these.
CREATE SCHEMA IF NOT EXISTS public;
CREATE SCHEMA IF NOT EXISTS "public";
CREATE TABLE t (a int PRIMARY KEY);
CREATE SCHEMA public;
CREATE SCHEMA IF NOT EXISTS;
CREATE SCHEMA public, b;
DROP SCHEMA nosuch;
DROP SCHEMA IF EXISTS nosuch;
DROP SCHEMA IF EXISTS "No such", other CASCADE;
DROP SCHEMA nosuch, other RESTRICT;
DROP SCHEMA IF EXISTS;
DROP SCHEMA IF NOT EXISTS nosuch;
DROP SCHEMA nosuch.b;

-- All that is in it goes with DROP SCHEMA public. Tools that start anew make it again behind that, as Prisma does.
CREATE SEQUENCE s;
CREATE TABLE "Two words" (id serial, a int DEFAULT nextval('s'), CHECK (a > 0));
CREATE SEQUENCE owned OWNED BY "Two words".a;
CREATE INDEX i ON "Two words" (a);
CREATE VIEW seen AS SELECT a FROM "Two words";
CREATE VIEW "All seen" AS SELECT count(*) FROM seen;
INSERT INTO "Two words" DEFAULT VALUES;
DROP SCHEMA public;
DROP SCHEMA IF EXISTS nosuch, public RESTRICT;
DROP SCHEMA public, nosuch CASCADE;
SET search_path = '';
DROP SCHEMA public;
RESET search_path;
BEGIN;
DROP SCHEMA public CASCADE;
SELECT * FROM t;
ROLLBACK;
SELECT * FROM "Two words";
BEGIN;
DROP SCHEMA IF EXISTS nosuch, public CASCADE;
CREATE SCHEMA public;
CREATE TABLE t (b int);
CREATE SEQUENCE owned;
COMMIT;
SELECT * FROM t;
SELECT * FROM "Two words";
SELECT nextval('owned'), nextval('s');
DROP SEQUENCE owned;
DROP SCHEMA "public" CASCADE;
CREATE SCHEMA "public";
SELECT * FROM t;
DROP SCHEMA public;
CREATE SCHEMA public;
CREATE TABLE t (a int);

-- They take a snapshot, and an error ends the transaction as any other.
BEGIN;
CREATE SCHEMA IF NOT EXISTS public;
DROP SCHEMA IF EXISTS nosuch;
SET TRANSACTION ISOLATION LEVEL REPEATABLE READ;
ROLLBACK;
BEGIN;
CREATE SCHEMA public;
CREATE SCHEMA IF NOT EXISTS public;
ROLLBACK;
SET client_min_messages = warning;
CREATE SCHEMA IF NOT EXISTS public;
DROP SCHEMA IF EXISTS nosuch;
RESET client_min_messages;

-- The search_path says where a name without a schema is looked for.
SELECT current_schema(), current_schema;
SET search_path = '';
SHOW search_path;
SELECT current_schema() IS NULL;
SELECT * FROM t;
SELECT t.a FROM public.t;
INSERT INTO t VALUES (1);
INSERT INTO public.t VALUES (1) RETURNING public.t.a;
UPDATE t SET a = 2;
DELETE FROM t;
SELECT * FROM public.t AS one JOIN t AS two ON true;
CREATE TABLE u (a int);
CREATE TABLE public.u (a int);
CREATE TABLE IF NOT EXISTS public.u (a int);
CREATE TABLE public.v AS SELECT a, lower('A') AS b FROM public.t;
CREATE INDEX ON t (a);
CREATE INDEX i ON public.t (a);
DROP INDEX i;
DROP INDEX IF EXISTS i;
DROP INDEX public.i;
ALTER TABLE t ADD b int;
ALTER TABLE IF EXISTS t ADD b int;
ALTER TABLE public.t ADD b int;
TRUNCATE t;
TRUNCATE public.t, public.v;
DROP TABLE public.u, u;
DROP TABLE IF EXISTS u, public.u;
BEGIN;
DROP INDEX IF EXISTS i;
CREATE INDEX i ON public.t (a);
DROP INDEX public.i;
COMMIT;

-- Only what stands in it counts, and in this order.
SET search_path = "$user";
SELECT * FROM t;
SET search_path = pg_catalog;
SELECT current_schema();
SELECT * FROM t;
SET search_path = pg_catalog, public;
SHOW search_path;
SELECT current_schema();
SELECT * FROM t;
SET search_path = public, "$user", 'public';
SHOW search_path;
SELECT current_schema();
SELECT * FROM t;
RESET search_path;
SHOW search_path;
SELECT set_config('search_path', '', false), current_schema() IS NULL;
SHOW search_path;
SELECT set_config('search_path', ' PUBLIC , "pg_catalog" ', false), current_schema();
SELECT * FROM t;
PREPARE all_of AS SELECT * FROM t;
BEGIN;
SET search_path = '';
SELECT count(*) FROM public.t;
ROLLBACK;
EXECUTE all_of;
RESET search_path;
DROP TABLE t, v;
