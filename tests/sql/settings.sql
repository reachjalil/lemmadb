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

-- What a transaction set is taken back with it.
BEGIN;
SET application_name = 'inside';
SHOW application_name;
ROLLBACK;
SHOW application_name;
