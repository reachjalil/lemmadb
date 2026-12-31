-- Sequences: how they count, what they are told, and what else rests on them.

CREATE SEQUENCE s;
SELECT last_value, is_called FROM s;
SELECT nextval('s'), nextval('s'), currval('s'), lastval();
SELECT last_value, is_called FROM s;
CREATE SEQUENCE s;
CREATE SEQUENCE IF NOT EXISTS s;
SELECT setval('s', 7), currval('s'), nextval('s');
SELECT setval('s', 7, false), currval('s'), nextval('s');
SELECT nextval(NULL), currval(NULL), setval('s', NULL), setval(NULL, 5);
SELECT nextval('s') + nextval('s') * 1000, coalesce(NULL, nextval('s'), nextval('s')), currval('s');

-- Up, down, and round
CREATE SEQUENCE up INCREMENT BY 10 MINVALUE 5 MAXVALUE 40 START WITH 15 CACHE 1 NO CYCLE;
SELECT nextval('up'), nextval('up'), nextval('up');
SELECT nextval('up');
SELECT currval('up'), setval('up', 5);
SELECT setval('up', 4);
SELECT setval('up', 41);
CREATE SEQUENCE down INCREMENT -1 MINVALUE -3;
SELECT nextval('down'), nextval('down'), nextval('down');
SELECT nextval('down');
ALTER SEQUENCE down CYCLE;
SELECT nextval('down'), last_value FROM down;
CREATE SEQUENCE round MINVALUE 2 MAXVALUE 4 START 3 CYCLE;
SELECT nextval('round') FROM generate_series(1, 5);
CREATE SEQUENCE high INCREMENT 9223372036854775807;
SELECT nextval('high');
SELECT nextval('high');
CREATE SEQUENCE low INCREMENT -1;
SELECT setval('low', -9223372036854775808);
SELECT nextval('low');
CREATE SEQUENCE small AS smallint;
SELECT setval('small', 32767, false), nextval('small');
SELECT nextval('small');
SELECT setval('small', 32768);

-- What can't be meant
CREATE SEQUENCE odd AS text;
CREATE SEQUENCE odd AS smallint MAXVALUE 40000;
CREATE SEQUENCE odd AS smallint MINVALUE -40000;
CREATE SEQUENCE odd INCREMENT 0;
CREATE SEQUENCE odd MINVALUE 5 MAXVALUE 4;
CREATE SEQUENCE odd MINVALUE 5 START 4;
CREATE SEQUENCE odd MAXVALUE 5 START 6;
CREATE SEQUENCE odd CACHE 0;
CREATE SEQUENCE odd START 1 START 2;
CREATE SEQUENCE odd NO CYCLE CYCLE;
CREATE SEQUENCE odd MINVALUE 9223372036854775808;
CREATE SEQUENCE odd START WITH 1.5;
CREATE SEQUENCE odd START WITH;
CREATE SEQUENCE odd SEQUENCE NAME s;
CREATE SEQUENCE odd OWNED BY s;
CREATE SEQUENCE odd OWNED BY nosuch.id;
CREATE SEQUENCE odd OWNED BY s.last_value;
CREATE SEQUENCE odd OWNED BY lemma;

-- Before a session has got a number there is none that it could ask for.
CREATE SEQUENCE fresh;
SELECT currval('fresh');
SELECT nextval('nosuch');
SELECT currval('nosuch');
SELECT setval('nosuch', 1);
SELECT nextval('other.s');
SELECT nextval(' Public.S '), nextval('"s"'), nextval('public."s"'::regclass);
SELECT nextval('"S"');
SELECT nextval('');
SELECT nextval('a b');
SELECT nextval('a.');
SELECT nextval('"a');
SELECT nextval();
SELECT nextval('s', 1);
SELECT setval('s');
SELECT pg_typeof(nextval('s')), pg_typeof(lastval());
CREATE SEQUENCE "Odd one";
SELECT nextval('"Odd one"'), currval('public."Odd one"');
SELECT nextval('Odd one');

-- ALTER SEQUENCE
CREATE SEQUENCE a START WITH 5;
SELECT nextval('a'), nextval('a');
ALTER SEQUENCE a RESTART;
SELECT nextval('a');
ALTER SEQUENCE a RESTART WITH 20;
SELECT nextval('a');
ALTER SEQUENCE a START 40;
SELECT nextval('a');
ALTER SEQUENCE a RESTART INCREMENT BY 5;
SELECT nextval('a'), nextval('a');
ALTER SEQUENCE a MAXVALUE 50;
SELECT nextval('a');
SELECT nextval('a');
ALTER SEQUENCE a MAXVALUE 48;
ALTER SEQUENCE a MAXVALUE 48 START 1;
ALTER SEQUENCE a MINVALUE 41;
ALTER SEQUENCE a NO MAXVALUE;
SELECT nextval('a');
ALTER SEQUENCE a AS smallint;
ALTER SEQUENCE a RESTART 32768;
ALTER SEQUENCE a RESTART 0;
ALTER SEQUENCE a AS bigint MAXVALUE 100000 RESTART 40000;
ALTER SEQUENCE a AS smallint;
ALTER SEQUENCE a;
ALTER SEQUENCE nosuch RESTART;
ALTER SEQUENCE IF EXISTS nosuch RESTART;
ALTER SEQUENCE a RENAME TO s;
ALTER SEQUENCE a RENAME TO b;
SELECT currval('b'), nextval('b'), lastval();
SELECT nextval('a');
ALTER TABLE b RENAME TO c;
ALTER SEQUENCE IF EXISTS b RENAME TO d;

-- A ROLLBACK gives no number back, but it takes back what the sequence was told.
BEGIN;
SELECT nextval('c');
SELECT setval('s', 500);
ROLLBACK;
SELECT nextval('c'), nextval('s');
BEGIN;
ALTER SEQUENCE s RESTART WITH 7;
SELECT nextval('s'), nextval('s');
ROLLBACK;
SELECT nextval('s');
BEGIN;
SELECT nextval('s');
ALTER SEQUENCE s INCREMENT 3;
SELECT nextval('s');
ROLLBACK;
SELECT nextval('s');
BEGIN;
CREATE SEQUENCE gone;
SELECT nextval('gone');
ROLLBACK;
SELECT nextval('gone');

-- The sequence behind a column that counts
CREATE TABLE t (id serial PRIMARY KEY, x int GENERATED ALWAYS AS IDENTITY, big bigserial, "N o" smallserial, n text);
SELECT pg_get_serial_sequence('t', 'id'), pg_get_serial_sequence('public.T', 'x'), pg_get_serial_sequence('t', 'N o');
SELECT pg_get_serial_sequence('t', 'n'), pg_get_serial_sequence(NULL, 'n');
SELECT pg_get_serial_sequence('t', 'ID');
SELECT pg_get_serial_sequence('nosuch', 'id');
INSERT INTO t (n) VALUES ('a'), ('b');
SELECT currval('t_id_seq'), currval('t_x_seq'), nextval('t_big_seq'), lastval();
SELECT last_value, is_called FROM t_id_seq;
SELECT setval('t_id_seq', 100);
SELECT setval('"t_N o_seq"', 40000);
INSERT INTO t (n) VALUES ('c') RETURNING *;
SELECT setval(pg_get_serial_sequence('t', 'id'), max(id) + 5) FROM t;
SELECT setval('t_id_seq', (SELECT max(id) FROM t));
SELECT setval(pg_get_serial_sequence('t', 'id'), coalesce(max(id), 0) + 1, false) FROM t;
INSERT INTO t (n) VALUES ('d') RETURNING *;
ALTER SEQUENCE t_id_seq RESTART WITH 200;
ALTER SEQUENCE t_x_seq INCREMENT 7;
INSERT INTO t (n) VALUES ('e'), ('f') RETURNING *;
ALTER SEQUENCE t_x_seq OWNED BY NONE;
DROP SEQUENCE t_x_seq;
DROP SEQUENCE t_id_seq;
DROP SEQUENCE t_id_seq CASCADE;
INSERT INTO t (n) VALUES ('g');
INSERT INTO t (id, n) VALUES (1000, 'h') RETURNING *;

-- Its name is one that nothing else has, and it stays when the table or the column gets another name.
CREATE TABLE u (id int);
CREATE SEQUENCE u_id_seq;
DROP TABLE u;
CREATE TABLE u (id serial, id2 int GENERATED BY DEFAULT AS IDENTITY);
SELECT pg_get_serial_sequence('u', 'id'), nextval('u_id_seq'), nextval('u_id_seq1');
CREATE TABLE u_id_seq1 (a int);
CREATE INDEX u_id_seq1 ON u (id);
CREATE SEQUENCE u_id2_seq;
ALTER TABLE t RENAME TO u_id2_seq;
ALTER TABLE u RENAME TO v;
ALTER TABLE v RENAME COLUMN id TO nr;
SELECT pg_get_serial_sequence('v', 'nr'), pg_get_serial_sequence('v', 'id2');
CREATE TABLE u (id serial);
SELECT pg_get_serial_sequence('u', 'id');
ALTER SEQUENCE u_id_seq1 RENAME TO w;
INSERT INTO v DEFAULT VALUES RETURNING *;
SELECT pg_get_serial_sequence('v', 'nr'), currval('w');
ALTER TABLE v DROP COLUMN nr;
SELECT nextval('w');
DROP TABLE v;
SELECT nextval('u_id2_seq');

-- Defaults that count
CREATE SEQUENCE one;
CREATE SEQUENCE ten INCREMENT BY 10;
CREATE TABLE d (id int DEFAULT nextval('one'), code text DEFAULT 'c' || nextval('public.ten'::regclass), n int);
INSERT INTO d (n) VALUES (1), (2) RETURNING *;
DROP SEQUENCE one;
DROP SEQUENCE one, ten;
ALTER SEQUENCE ten RENAME TO "Ten";
INSERT INTO d (n) VALUES (3) RETURNING *;
DROP SEQUENCE one, "Ten" CASCADE;
INSERT INTO d (n) VALUES (4) RETURNING *;
CREATE TABLE odd (id int DEFAULT nextval('nosuch'));
ALTER TABLE d ALTER id SET DEFAULT nextval('nosuch');
CREATE SEQUENCE one;
ALTER TABLE d ALTER id SET DEFAULT nextval('one'), ADD more int NOT NULL DEFAULT nextval('one'), ADD own serial;
SELECT * FROM d ORDER BY n;
INSERT INTO d (n) VALUES (5) RETURNING *;
CREATE TABLE e (k int DEFAULT nextval('d_own_seq'));
INSERT INTO e DEFAULT VALUES RETURNING k;
ALTER TABLE d DROP COLUMN own;
DROP TABLE d;
DROP TABLE d CASCADE;
INSERT INTO e DEFAULT VALUES RETURNING k;
CREATE TABLE f (id serial, k int DEFAULT nextval('f_id_seq'));
INSERT INTO f DEFAULT VALUES;
INSERT INTO f DEFAULT VALUES;
SELECT * FROM f ORDER BY id;
ALTER TABLE f ALTER id DROP DEFAULT, ALTER id DROP NOT NULL;
INSERT INTO f DEFAULT VALUES RETURNING *;
ALTER TABLE f DROP id CASCADE;
INSERT INTO f DEFAULT VALUES RETURNING *;

-- Who owns a sequence takes it along.
CREATE TABLE g (id int, n int);
CREATE SEQUENCE g_seq OWNED BY g.id;
SELECT pg_get_serial_sequence('g', 'id');
ALTER SEQUENCE g_seq OWNED BY public.g.n;
SELECT pg_get_serial_sequence('g', 'id'), pg_get_serial_sequence('g', 'n');
ALTER SEQUENCE g_seq OWNED BY g.nosuch;
ALTER SEQUENCE g_seq OWNED BY NONE;
ALTER TABLE g ALTER n SET DEFAULT nextval('g_seq');
ALTER SEQUENCE g_seq OWNED BY g.n;
INSERT INTO g (id) VALUES (1), (2) RETURNING n;
TRUNCATE g;
INSERT INTO g (id) VALUES (3) RETURNING n;
BEGIN;
TRUNCATE g RESTART IDENTITY;
INSERT INTO g (id) VALUES (4) RETURNING n;
ROLLBACK;
INSERT INTO g (id) VALUES (5) RETURNING n;
TRUNCATE g RESTART IDENTITY;
INSERT INTO g (id) VALUES (6) RETURNING n;
DROP TABLE g;
SELECT nextval('g_seq');

-- An identity that is told how to count
CREATE TABLE h (id int GENERATED ALWAYS AS IDENTITY (START WITH 10 INCREMENT BY 5 MAXVALUE 20), n int);
INSERT INTO h (n) VALUES (1), (2) RETURNING *;
INSERT INTO h (n) VALUES (3), (4) RETURNING *;
ALTER SEQUENCE h_id_seq NO MAXVALUE;
INSERT INTO h (n) VALUES (5) RETURNING *;
ALTER TABLE h ALTER id TYPE smallint;
SELECT setval('h_id_seq', 32763);
INSERT INTO h (n) VALUES (6) RETURNING *;
ALTER TABLE h ALTER id TYPE text;
TRUNCATE h RESTART IDENTITY;
INSERT INTO h (n) VALUES (7) RETURNING *;
CREATE TABLE i (id int GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME h_id_seq));
CREATE TABLE i (id int GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME public.nr NO MINVALUE CACHE 1 RESTART 3));
INSERT INTO i DEFAULT VALUES RETURNING *;
SELECT currval('nr'), pg_get_serial_sequence('i', 'id');
CREATE TABLE odd (id int GENERATED ALWAYS AS IDENTITY (AS bigint));
CREATE TABLE odd (id int GENERATED ALWAYS AS IDENTITY ());
CREATE TABLE odd (id serial DEFAULT 1);
CREATE TABLE odd (id serial GENERATED ALWAYS AS IDENTITY);
CREATE TABLE odd (id serial NULL);

-- When a number is taken: in one row by the order of the columns, and in several by the order of the text.
CREATE TABLE o (a int, b int, c int DEFAULT nextval('one'), d int DEFAULT nextval('one'));
SELECT setval('one', 100);
INSERT INTO o (d, b, a) VALUES (nextval('one'), nextval('one'), nextval('one')) RETURNING *;
INSERT INTO o (d, b, a) VALUES (DEFAULT, nextval('one'), nextval('one')), (nextval('one'), nextval('one'), 0) RETURNING *;
UPDATE o SET d = nextval('one'), a = DEFAULT, b = nextval('one') WHERE a = 0 RETURNING *;
CREATE TABLE k (id int PRIMARY KEY CHECK (id < 10), n int DEFAULT nextval('one'));
INSERT INTO k (id) VALUES (1), (2);
INSERT INTO k (id) VALUES (1), (3), (2) ON CONFLICT (id) DO UPDATE SET n = nextval('one') RETURNING *;
INSERT INTO k (id) VALUES (1) ON CONFLICT DO NOTHING;
INSERT INTO k (id) VALUES (11);
SELECT currval('one');
SELECT nextval('one'), id FROM (SELECT id FROM k ORDER BY id DESC) AS q;
SELECT nextval('one') FROM k LIMIT 1 OFFSET 1;
SELECT nextval('one') FROM k LIMIT 0;
SELECT nextval('one') WHERE false;
SELECT count(*), nextval('one'), currval('one') FROM k;
CREATE TABLE copy AS SELECT nextval('one') AS nr, 'x' AS x FROM generate_series(1, 3);
SELECT * FROM copy;
INSERT INTO copy SELECT nextval('one'), nextval('up') RETURNING *;
SELECT setval('up', 10), nextval('up');
INSERT INTO copy SELECT nextval('one'), nextval('up') RETURNING *;
EXPLAIN (COSTS OFF) SELECT nextval('one');
PREPARE p AS SELECT nextval('one');
SELECT currval('one');
EXECUTE p;
EXECUTE p;
PREPARE q (text) AS SELECT nextval($1), currval($1);
EXECUTE q ('one');
EXECUTE q ('nosuch');

-- A sequence is a relation too, though not one to write to.
SELECT q.last_value, x.b FROM one AS q, one AS x (a, l, b) WHERE q.last_value = x.a;
-- Its row has to meet a WHERE as any other
SELECT last_value FROM one WHERE last_value > 1000;
SELECT last_value FROM one WHERE last_value < 1000;
SELECT count(*) FROM one WHERE last_value > 1000;
SELECT count(*) FILTER (WHERE is_called), count(*) FROM one WHERE is_called IS NULL;
SELECT 1 WHERE EXISTS (SELECT 1 FROM one WHERE last_value > 1000);
SELECT q.last_value FROM one AS q JOIN one AS x ON x.last_value > 1000;
SELECT q.last_value, x.last_value FROM one AS q LEFT JOIN one AS x ON x.last_value > 1000;
SELECT q.last_value, x.last_value FROM one AS q, LATERAL (SELECT * FROM one WHERE last_value > q.last_value) AS x;
SELECT last_value FROM one LIMIT 0;
SELECT last_value FROM one ORDER BY last_value OFFSET 1;
CREATE TABLE one (a int);
CREATE SEQUENCE k;
INSERT INTO one VALUES (1);
UPDATE one SET last_value = 5;
DELETE FROM one;
TRUNCATE one;
CREATE INDEX ON one (last_value);
SELECT nextval('k');
ALTER SEQUENCE k RESTART;
DROP SEQUENCE k;
DROP TABLE one;
DROP INDEX one;
DROP SEQUENCE nosuch;
DROP SEQUENCE IF EXISTS nosuch, up, down;
DISCARD SEQUENCES;
SELECT currval('one');
SELECT lastval();
SELECT nextval('one');

-- The files of pg_dump leave the search_path empty. A default still finds its sequence.
CREATE SEQUENCE s;
CREATE TABLE t (id serial, n int DEFAULT nextval('s'), g int GENERATED BY DEFAULT AS IDENTITY (START 5), a text);
SELECT nextval('s');
SET search_path TO '';
SELECT nextval('s');
SELECT currval('s');
SELECT nextval('public.s'), currval('public.s'), lastval();
INSERT INTO public.t (a) VALUES ('x') RETURNING *;
SELECT lastval(), currval('public.t_id_seq'::regclass);
SELECT pg_get_serial_sequence('t', 'id');
SELECT pg_get_serial_sequence('public.t', 'id'), pg_get_serial_sequence('public.t', 'g');
SELECT last_value FROM public.t_id_seq;
SELECT last_value FROM t_id_seq;
SELECT setval('public.t_id_seq', 20), setval('public.t_g_seq', 30, false);
CREATE SEQUENCE public.u OWNED BY public.t.a;
CREATE SEQUENCE public.w OWNED BY t.a;
ALTER SEQUENCE u RESTART 5;
ALTER SEQUENCE IF EXISTS u RESTART 5;
ALTER SEQUENCE public.u RESTART 5;
ALTER TABLE public.t ALTER a SET DEFAULT nextval('u');
ALTER TABLE public.t ALTER a SET DEFAULT nextval('public.u');
INSERT INTO public.t DEFAULT VALUES RETURNING *;
DROP SEQUENCE s;
DROP SEQUENCE public.s;
DROP SEQUENCE public.t_g_seq;
DROP SEQUENCE public.s CASCADE;
CREATE TABLE public.v (id serial, g int GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME public.named));
INSERT INTO public.v DEFAULT VALUES RETURNING *;
ALTER TABLE public.v RENAME TO v3;
ALTER SEQUENCE public.v_id_seq RENAME TO v3_id_seq;
INSERT INTO public.v3 DEFAULT VALUES RETURNING *;
TRUNCATE public.v3 RESTART IDENTITY;
INSERT INTO public.v3 DEFAULT VALUES RETURNING *;
RESET search_path;
SELECT nextval('u'), nextval('named');
SELECT * FROM t;
SELECT * FROM currval('u') WITH ORDINALITY;
SELECT * FROM lastval() AS l;
DROP TABLE t, v3;

-- A column in front goes, and in the same statement the sequence behind another one changes. It counts on.
CREATE TABLE moved (a int, b serial, c int, d int GENERATED BY DEFAULT AS IDENTITY);
INSERT INTO moved (a) VALUES (1), (2), (3);
ALTER TABLE moved DROP a, ALTER c SET DEFAULT nextval('moved_b_seq'), ALTER d SET INCREMENT 5;
INSERT INTO moved DEFAULT VALUES RETURNING *;
BEGIN;
ALTER TABLE moved DROP b CASCADE, ADD b serial, ADD e int DEFAULT nextval('moved_b_seq');
SELECT * FROM moved ORDER BY d;
ROLLBACK;
INSERT INTO moved DEFAULT VALUES RETURNING *;
DROP TABLE moved;
CREATE TABLE moved (a int, b serial);
INSERT INTO moved (a) VALUES (1), (2);
ALTER TABLE moved DROP a, ALTER b DROP DEFAULT;
SELECT nextval('moved_b_seq');
DROP TABLE moved;

-- How a text names one
CREATE SEQUENCE "My seq";
CREATE SEQUENCE "a.""b";
CREATE SEQUENCE "my-seq";
SELECT nextval('"My seq"'), nextval(' "My seq" '), nextval('public."My seq"'), nextval('PUBLIC . "My seq"');
SELECT nextval('my-seq'), nextval('public.MY-SEQ'), nextval('"a.""b"'), nextval('public."a.""b"');
SELECT nextval('My seq');
SELECT nextval('"My seq');
SELECT nextval('"My" seq');
SELECT nextval('public.');
SELECT nextval('public..s');
SELECT nextval(' ');
SELECT nextval('nobody.s');
DROP SEQUENCE "My seq", "a.""b", "my-seq";

-- As dump files have it
CREATE SEQUENCE public.film_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;
CREATE TABLE public.film (id integer DEFAULT nextval('public.film_id_seq'::regclass) NOT NULL, title text);
ALTER SEQUENCE public.film_id_seq OWNED BY public.film.id;
ALTER TABLE ONLY public.film ALTER COLUMN id SET DEFAULT nextval('public.film_id_seq'::regclass);
SELECT pg_catalog.setval('public.film_id_seq', 1000, true);
INSERT INTO film (title) VALUES ('M') RETURNING *;
DROP TABLE film;
DROP SEQUENCE film_id_seq;

-- A type change carries the old type's endpoints across a change of direction.
CREATE TABLE counters (n integer GENERATED BY DEFAULT AS IDENTITY);
ALTER SEQUENCE counters_n_seq RESTART WITH 2 INCREMENT BY -1 AS smallint NO MAXVALUE;
SELECT seqtypid::regtype, seqstart, seqmin, seqmax, seqincrement FROM pg_sequence WHERE seqrelid = 'counters_n_seq'::regclass;
INSERT INTO counters DEFAULT VALUES RETURNING n;
INSERT INTO counters DEFAULT VALUES RETURNING n;
DROP TABLE counters;
CREATE SEQUENCE downwards AS integer INCREMENT -1;
ALTER SEQUENCE downwards INCREMENT 1 RESTART -2 AS smallint NO MINVALUE;
SELECT seqmin, seqmax, seqincrement FROM pg_sequence WHERE seqrelid = 'downwards'::regclass;
SELECT nextval('downwards');
DROP SEQUENCE downwards;
CREATE SEQUENCE bounded AS integer MAXVALUE 90;
ALTER SEQUENCE bounded AS smallint INCREMENT -1 NO MAXVALUE;
ALTER SEQUENCE bounded AS smallint INCREMENT -1 MAXVALUE 12;
SELECT seqmin, seqmax, seqincrement FROM pg_sequence WHERE seqrelid = 'bounded'::regclass;
DROP SEQUENCE bounded;
