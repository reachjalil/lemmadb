-- Settings for one transaction, and settings that only the client knows.

SET lock_timeout = 5;

-- A SET LOCAL ends with the transaction, however that ends.
BEGIN;
SET LOCAL lock_timeout = 7;
SHOW lock_timeout;
COMMIT;
SHOW lock_timeout;
BEGIN;
SET LOCAL lock_timeout TO DEFAULT;
SHOW lock_timeout;
ROLLBACK;
SHOW lock_timeout;

-- With a SET of the same name the last one counts until the end. What the SET said stays, if it is committed.
BEGIN; SET lock_timeout = 1; SET LOCAL lock_timeout = 2; SHOW lock_timeout; COMMIT; SHOW lock_timeout;
BEGIN; SET lock_timeout = 3; SET LOCAL lock_timeout = 4; ROLLBACK; SHOW lock_timeout;
BEGIN; SET LOCAL lock_timeout = 5; SET lock_timeout = 6; SHOW lock_timeout; COMMIT; SHOW lock_timeout;
BEGIN; SET LOCAL lock_timeout = 7; SET lock_timeout = 8; ROLLBACK; SHOW lock_timeout;
BEGIN; SET lock_timeout = 1; SET LOCAL lock_timeout = 2; SET lock_timeout = 3; SET LOCAL lock_timeout = 4; COMMIT; SHOW lock_timeout;
BEGIN; SET LOCAL lock_timeout = 5; RESET lock_timeout; SHOW lock_timeout; COMMIT; SHOW lock_timeout;
SET lock_timeout = 5;
BEGIN; SET LOCAL lock_timeout = 7; RESET ALL; SHOW lock_timeout; ROLLBACK; SHOW lock_timeout;

BEGIN; SET LOCAL datestyle = 'iso, dmy'; SET datestyle = 'iso'; COMMIT; SHOW datestyle;
BEGIN; SET datestyle = 'iso, ymd'; SET LOCAL datestyle = 'iso'; COMMIT; SHOW datestyle;
RESET datestyle;

-- With savepoints
BEGIN; SET LOCAL lock_timeout = 1; SAVEPOINT a; SET LOCAL lock_timeout = 2; ROLLBACK TO a; SHOW lock_timeout; COMMIT; SHOW lock_timeout;
BEGIN; SET LOCAL lock_timeout = 1; SAVEPOINT a; SET lock_timeout = 2; ROLLBACK TO a; SHOW lock_timeout; COMMIT; SHOW lock_timeout;
BEGIN; SAVEPOINT a; SET LOCAL lock_timeout = 2; RELEASE a; SHOW lock_timeout; COMMIT; SHOW lock_timeout;
BEGIN; SET lock_timeout = 1; SAVEPOINT a; SET LOCAL lock_timeout = 2; RELEASE a; SHOW lock_timeout; COMMIT; SHOW lock_timeout;
BEGIN; SET LOCAL lock_timeout = 3; SAVEPOINT a; SET lock_timeout = 4; RELEASE a; COMMIT; SHOW lock_timeout;
BEGIN; SAVEPOINT a; SET LOCAL lock_timeout = 2; SELECT 1 / 0; ROLLBACK TO a; SHOW lock_timeout; COMMIT;

-- Alone it does nothing but look at the value. Statements that arrive together are one transaction.
SET LOCAL lock_timeout = 7;
SHOW lock_timeout;
SET LOCAL lock_timeout = nonsense;
SET LOCAL lock_timeout = 1, 2;
SET LOCAL nothing = 1;
SET LOCAL server_version = 1;
SET LOCAL lock_timeout = 7 \; SHOW lock_timeout;
SHOW lock_timeout;

-- set_config can do the same, and it says nothing about being alone.
SELECT set_config('lock_timeout', '8', true), current_setting('lock_timeout');
SHOW lock_timeout;
BEGIN;
SELECT set_config('lock_timeout', '8', true);
SHOW lock_timeout;
SELECT set_config('lock_timeout', '9', false);
SELECT set_config('lock_timeout', NULL, true);
COMMIT;
SHOW lock_timeout;

-- The other ways to write it, and what follows from a setting
BEGIN;
SET LOCAL SEARCH_PATH TO public, "$user","public";
SHOW search_path;
SELECT current_schemas(false), current_schemas(true);
SET LOCAL TIME ZONE 'Asia/Tokyo';
SET LOCAL datestyle = 'ISO, DMY';
SET LOCAL IntervalStyle TO iso_8601;
SELECT timestamptz '2026-01-01 00:00Z' AS there, date '1/2/2026' AS day, interval '1 day' AS time;
SET LOCAL TIME ZONE LOCAL;
SET LOCAL NAMES 'UTF8';
SET LOCAL ROLE NONE;
SET LOCAL SESSION AUTHORIZATION DEFAULT;
SHOW TIME ZONE;
SET LOCAL default_transaction_read_only = on;
COMMIT;
SELECT timestamptz '2026-01-01 00:00Z' AS there, date '1/2/2026' AS day, interval '1 day' AS time;
SHOW search_path;
SHOW transaction_read_only;
BEGIN;
SET LOCAL TRANSACTION ISOLATION LEVEL REPEATABLE READ;
SET LOCAL transaction_read_only = on;
SHOW transaction_isolation;
SHOW transaction_read_only;
COMMIT;
SHOW transaction_read_only;
SET LOCAL TRANSACTION READ ONLY;
BEGIN; SET LOCAL client_min_messages = error; DROP TABLE IF EXISTS town; COMMIT;
DROP TABLE IF EXISTS town;
SET ROLE postgres;
BEGIN; SET LOCAL ROLE NONE; RESET ALL; SHOW role; COMMIT; SHOW role;
BEGIN; SET LOCAL SESSION AUTHORIZATION postgres; SHOW role; COMMIT; SHOW role;
RESET ROLE;
SET LOCAL;
SET LOCAL lock_timeout;
SET LOCAL SESSION lock_timeout = 1;
SET SESSION LOCAL lock_timeout = 1;
RESET LOCAL lock_timeout;

-- A name with a dot in it is the client's own, and takes any text. Before the first SET nobody knows it.
SELECT current_setting('app.who', true) IS NULL AS nothing;
SELECT current_setting('app.who');
SHOW app.who;
SET app.who = 'it''s me';
SHOW app.who;
SELECT current_setting('app.who'), current_setting('APP.Who', true);
SET app.who = 1.50; SHOW app.who;
SET app.who = -7; SHOW app.who;
SET app.who = on; SHOW app.who;
SET app.who TO "Some Word"; SHOW app.who;
SET app.who = 1, 2;
RESET app.who;
SHOW app.who;
SELECT current_setting('app.who', true) = '' AS empty;

-- After its transaction it is known, with nothing in it.
BEGIN;
SELECT set_config('request.jwt.claims', '{"sub": "7"}', true);
SELECT current_setting('request.jwt.claims', true);
COMMIT;
SELECT current_setting('request.jwt.claims', true) = '' AS empty;
BEGIN; SET LOCAL app.a = 1; ROLLBACK; SELECT current_setting('app.a', true) = '' AS empty;
BEGIN; SAVEPOINT a; SET app.b = 1; ROLLBACK TO a; SELECT current_setting('app.b', true) = '' AS empty; COMMIT;
SELECT set_config('app.c', '1', true), current_setting('app.c');
SELECT current_setting('app.c', true) = '' AS empty;
SET LOCAL app.d = 1;
SHOW app.d;
SET app.e = 1, 2;
SELECT current_setting('app.e', true) IS NULL AS nothing;
RESET app.f;
SHOW app.f;
SELECT set_config('app.g', NULL, false) = '' AS empty;
SET app.h = 'here'; RESET ALL; SHOW app.h;
SET app.h = 'here'; DISCARD ALL; SHOW app.h;
BEGIN; SET app.h = 1; SET LOCAL app.h = 2; SHOW app.h; COMMIT; SHOW app.h;
BEGIN; SET app.h = 3; SET LOCAL app.h = 4; ROLLBACK; SHOW app.h;
BEGIN; SET LOCAL app.h TO DEFAULT; SHOW app.h; RESET ALL; COMMIT; SHOW app.h;

-- What can be such a name, and how it is written
SET a.b.c = 1; SHOW a.b.c;
SET "A".b = 1; SHOW a.b;
SET a.B = 2; SHOW a.b;
SET a.d = 1; SHOW "A".D;
SET "a.e$" = 1; SHOW a.e$;
SET "é"._f = 1; SHOW "é"._f;
SET local.a = 1; SHOW local.a;
SET session.a = 1; SHOW session.a;
SET LOCAL session.a = 2;
SET role.a = 1; SHOW role.a;
SET transaction.a = 1; SHOW transaction.a;
SET schema.a = 1; SHOW schema.a;
SET names.a = 1; SHOW names.a;
SET local = 1;
SET session TO 1;
SET app.user = 1;
SELECT set_config('app.user', '1', false);
SET a."b-c" = 1;
SET a."1b" = 1;
SELECT set_config('.a', 'x', false);
SELECT set_config('a.', 'x', false);
SELECT set_config('a..b', 'x', false);
SELECT set_config('a b.c', 'x', false);
SELECT set_config('ab', 'x', false);
SELECT set_config('', 'x', false);
RESET "a-b".c;
SELECT current_setting('a-b.c', true) IS NULL AS nothing;
SELECT set_config('app.a_name_with_more_than_the_letters_that_the_name_of_a_column_can_have', 'x', false);
SHOW "app.a_name_with_more_than_the_letters_that_the_name_of_a_column";
SELECT current_setting('app.a_name_with_more_than_the_letters_that_the_name_of_a_column_can_have');

-- Rows of one user
CREATE TABLE note (id serial, who text DEFAULT current_setting('app.who', true), says text);
SET app.who = 'ada';
INSERT INTO note (says) VALUES ('one');
BEGIN; SET LOCAL app.who = 'bob'; INSERT INTO note (says) VALUES ('two'), ('three'); COMMIT;
PREPARE own AS SELECT id, says FROM note WHERE who = current_setting('app.who') ORDER BY id;
EXECUTE own;
BEGIN; SELECT set_config('app.who', 'bob', true); EXECUTE own; COMMIT;
EXECUTE own;
INSERT INTO note (says) VALUES (set_config('app.who', 'eve', true)) RETURNING says, current_setting('app.who');
SHOW app.who;
SELECT set_config('app.last', id::text, false) FROM note;
SHOW app.last;
SELECT set_config('app.broken', id::text, true), 1 / (id - 2) FROM note;
SELECT current_setting('app.broken', true) = '' AS empty;
