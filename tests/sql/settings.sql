-- SET, SHOW and RESET, as far as programs that connect need them.

SHOW client_encoding;
SHOW standard_conforming_strings;
SET standard_conforming_strings TO off;
SET standard_conforming_strings TO bogus;
SET standard_conforming_strings TO yes;
SHOW standard_conforming_strings;
SHOW timezone;
SHOW datestyle;

SET application_name = 'a test';
SHOW application_name;
RESET application_name;
SHOW application_name;
SET application_name TO DEFAULT;

-- A setting that nobody knows.
SHOW nothing;
SET nothing = 1;
RESET nothing;

-- The level that new transactions start with.
SET default_transaction_isolation = 'repeatable read';
BEGIN;
SHOW transaction_isolation;
COMMIT;
RESET default_transaction_isolation;
SHOW default_transaction_isolation;
SET default_transaction_isolation = 'high';
SET transaction_isolation = 'high';

-- RESET ALL is for all settings, and none has that name.
SET application_name = 'mine';
SET ALL TO DEFAULT;
SET "all" TO DEFAULT;
RESET "all";
SHOW application_name;
RESET ALL;
SHOW application_name;
RESET NAMES;
SHOW NAMES;

-- What can't change can't go back either.
RESET server_version;
RESET transaction_read_only;
RESET transaction_isolation;
RESET TRANSACTION ISOLATION LEVEL;
SET transaction_isolation TO DEFAULT;

-- A client can go back to who it is.
SHOW session_authorization;
SHOW SESSION AUTHORIZATION;
RESET session_authorization;
RESET SESSION AUTHORIZATION;
SHOW session_authorization;

SET SESSION AUTHORIZATION postgres;
SET SESSION AUTHORIZATION DEFAULT;
SET SESSION AUTHORIZATION other;
SELECT set_config('session_authorization', 'postgres', false);

-- It can also take its own role, or none.
SHOW ROLE;
SET ROLE 'postgres';
SHOW role;
SELECT current_user, session_user, current_setting('role');
RESET ALL;
SHOW role;
RESET ROLE;
SHOW role;
SET SESSION ROLE postgres;
SET SESSION AUTHORIZATION DEFAULT;
SHOW role;
SET role TO postgres;
DISCARD ALL;
SHOW role;
BEGIN;
SET ROLE postgres;
ROLLBACK;
SHOW role;
SET ROLE NONE;
SET ROLE other;
SET ROLE 'NONE';
SET ROLE DEFAULT;
SET ROLE 5;
SET ROLE a, b;
SELECT set_config('role', 'other', false);

-- The files of pg_dump begin with settings that change nothing here.
SET transaction_timeout = 0;
SHOW transaction_timeout;
RESET transaction_timeout;
SET transaction_timeout = never;
SHOW check_function_bodies;
SET check_function_bodies = false;
SHOW check_function_bodies;
SET check_function_bodies = 'YES';
SHOW check_function_bodies;
SET check_function_bodies = maybe;
SET xmloption = document;
SHOW xmloption;
SET xmloption = 'text';
SET row_security = off;
SHOW row_security;
SHOW default_tablespace;
SET default_tablespace = pg_default;
SHOW default_tablespace;
SET default_tablespace = '';
SET default_tablespace = fast;
SET default_table_access_method = heap;
SHOW default_table_access_method;
SET default_table_access_method = 'fast';
SET synchronize_seqscans TO 0;
SHOW synchronize_seqscans;
RESET synchronize_seqscans;
SHOW synchronize_seqscans;

-- Drivers send these.
SET plan_cache_mode = 'force_generic_plan';
SHOW plan_cache_mode;
SET plan_cache_mode = other;
SELECT set_config('jit', 'off', false), current_setting('jit'), current_setting('jit_or_not', true);
SET jit = 2;

-- Which messages a client wants
SET client_min_messages = info;
SHOW client_min_messages;
SET client_min_messages TO DEBUG;
SHOW client_min_messages;
SET client_min_messages = error;
COMMIT;
RESET client_min_messages;
COMMIT;

-- What a transaction set is taken back with it.
BEGIN;
SET application_name = 'inside';
SHOW application_name;
ROLLBACK;
SHOW application_name;

-- Limits of time come in ms, or with a unit, and are shown in the largest that fits.
SHOW statement_timeout;
SET statement_timeout = 1500;
SHOW statement_timeout;
SET statement_timeout = '5s';
SHOW statement_timeout;
SET lock_timeout TO '0.5 min';
SHOW lock_timeout;
SET lock_timeout = '86400000';
SHOW lock_timeout;
SET lock_timeout = '1600us';
SHOW lock_timeout;
SET idle_in_transaction_session_timeout = '90min';
SHOW idle_in_transaction_session_timeout;
SET idle_session_timeout = '2h';
SHOW idle_session_timeout;
RESET idle_session_timeout;
SET statement_timeout = 'soon';
SET statement_timeout = '5 seconds';
SET statement_timeout = -1;
SET statement_timeout = '25 d';
SHOW statement_timeout;
SET statement_timeout = 0;
RESET lock_timeout;
RESET idle_in_transaction_session_timeout;

-- A program's name can go to a terminal, so other letters are written out.
SET application_name = 'Zürich ~';
SHOW application_name;
RESET application_name;

-- Memory sizes default to kB and are shown in the largest whole unit.
SHOW work_mem;
SET work_mem TO '8MB';
SHOW work_mem;
BEGIN;
SET work_mem = 64;
SHOW work_mem;
ROLLBACK;
SHOW work_mem;
SET work_mem TO '1.5 MB';
SHOW work_mem;
SET work_mem TO '65536B';
SHOW work_mem;
SET work_mem TO '63kB';
SET work_mem TO '2TB';
SET work_mem TO '8mb';
RESET work_mem;
SHOW work_mem;

-- Drivers receive changes to IntervalStyle along with other session settings.
SET IntervalStyle TO iso_8601;
SHOW IntervalStyle;
SET IntervalStyle TO postgres_verbose;
SHOW IntervalStyle;
SET IntervalStyle TO sql_standard;
SHOW IntervalStyle;
SET IntervalStyle TO 'other';
RESET IntervalStyle;
SHOW IntervalStyle;

-- What else means UTC. How far a zone is from it can be said as well, and for nothing that has a name of its own.
SET TIME ZONE 'GMT';
SHOW TimeZone;
SET TIME ZONE 'etc/utc';
SHOW TIME ZONE;
SET TIME ZONE gmt;
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '+00:00' HOUR TO MINUTE;
SHOW TIME ZONE;
SET TIME ZONE LOCAL;
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '0' HOUR;
SET TIME ZONE INTERVAL '00:00';
SHOW TIME ZONE;
SET TIME ZONE DEFAULT;
SET TIME ZONE 0;
SHOW TIME ZONE;
SELECT timestamptz '2024-01-01 00:00+01';
SET TimeZone = '+00:00';
SHOW TimeZone;
SELECT timestamptz '2024-01-01 00:00+01';
SET TIME ZONE 'UTC', 'GMT';
SET TIME ZONE INTERVAL;
SET TimeZone = INTERVAL '0';
RESET TIME ZONE;

-- Functions read and change the same settings.
SELECT current_setting('work_mem'), pg_catalog.current_setting('WORK_MEM', true);
SELECT current_setting('nothing');
SELECT current_setting('nothing', false);
SELECT current_setting('nothing', true) IS NULL, current_setting('', true) IS NULL;
SELECT current_setting(NULL) IS NULL, current_setting('work_mem', NULL) IS NULL;
SELECT current_setting(1);
SELECT current_setting();
SELECT set_config('work_mem', '8192', false);
SHOW work_mem;
SELECT set_config('work_mem', NULL, NULL);
SHOW work_mem;
SELECT set_config(NULL, '1', false);
SELECT set_config('nothing', '1', false);
SELECT set_config('work_mem', 'much', false);
SELECT set_config('work_mem', 8192, false);
SELECT set_config('work_mem', '8MB');
SELECT set_config('server_version', '1', false);
SELECT set_config('transaction_isolation', 'read committed', false);
SELECT set_config('transaction_isolation', 'repeatable read', false);
SELECT set_config('transaction_isolation', NULL, false);
BEGIN ISOLATION LEVEL REPEATABLE READ;
SELECT current_setting('transaction_isolation'), current_setting('default_transaction_isolation');
COMMIT;

-- What one of them changes, the next one sees.
SELECT current_setting('application_name'), set_config('application_name', 'new', false), current_setting('application_name');
SELECT set_config('DateStyle', 'DMY', false), '01/02/2024'::text::date;
RESET DateStyle;
SELECT set_config('application_name', 'row ' || n, false) FROM generate_series(1, 3) AS n;
SHOW application_name;
SELECT n FROM generate_series(1, 3) AS n WHERE set_config('application_name', 'row ' || n, false) = 'row 2';
SHOW application_name;
SELECT set_config('application_name', 'outside', false), (SELECT current_setting('application_name'));
SELECT CASE WHEN false THEN (SELECT set_config('application_name', 'never', false)) END;
SHOW application_name;
SELECT (SELECT set_config('application_name', current_setting('application_name') || '.', false)) FROM generate_series(1, 3);
EXPLAIN (COSTS OFF) SELECT set_config('application_name', 'explained', false);
SHOW application_name;
VALUES (set_config('application_name', 'one', false), current_setting('application_name'));
SELECT * FROM set_config('application_name', 'two', false) AS name;
SELECT count(set_config('application_name', 'number ' || n, false)) FROM generate_series(1, 3) AS n;
SHOW application_name;
PREPARE configure AS SELECT set_config('application_name', $1, false);
SHOW application_name;
EXECUTE configure ('prepared');
EXECUTE configure (current_setting('application_name') || ' twice');
SHOW application_name;
CREATE TABLE who (name text DEFAULT current_setting('application_name'), size int);
INSERT INTO who VALUES (DEFAULT, 1), ((SELECT current_setting('work_mem')), 2) RETURNING *, (SELECT current_setting('work_mem'));
UPDATE who SET name = set_config('application_name', 'changed', false) WHERE size = 1 RETURNING *;
SHOW application_name;
DROP TABLE who;

-- A transaction that fails takes back what they have changed.
BEGIN;
SELECT set_config('application_name', 'inside', false);
SHOW application_name;
ROLLBACK;
SHOW application_name;
BEGIN;
SELECT set_config('application_name', 'inside', false);
SELECT nothing;
COMMIT;
SHOW application_name;
SELECT set_config('application_name', 'half', false), set_config('work_mem', 'much', false);
SHOW application_name;
RESET application_name;

-- One that is for the transaction alone may say again what holds already.
SELECT set_config('TimeZone', 'UTC', true), set_config('DateStyle', 'ISO, MDY', true), set_config('lc_monetary', 'C', true);
