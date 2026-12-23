-- SET, SHOW and RESET, as far as programs that connect need them.

SHOW client_encoding;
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
