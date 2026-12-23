-- Transactions as one session sees them. tests/random_sql.py has those of several sessions at once.

CREATE TABLE account (id int PRIMARY KEY, balance int NOT NULL CHECK (balance >= 0));
INSERT INTO account VALUES (1, 100), (2, 0);

-- All of it, or nothing.
BEGIN;
UPDATE account SET balance = balance - 30 WHERE id = 1;
UPDATE account SET balance = balance + 30 WHERE id = 2;
SELECT * FROM account ORDER BY id;
COMMIT;
BEGIN;
DELETE FROM account;
SELECT count(*) FROM account;
ROLLBACK;
SELECT * FROM account ORDER BY id;

-- After an error the transaction takes nothing but its end, and COMMIT ends it as ROLLBACK does.
BEGIN;
UPDATE account SET balance = balance + 50 WHERE id = 2;
UPDATE account SET balance = balance - 80 WHERE id = 1;
SELECT * FROM account;
UPDATE account SET balance = 0;
nonsense;
COMMIT;
SELECT * FROM account ORDER BY id;
BEGIN;
SELECT * FROM nothing;
ROLLBACK;
SELECT count(*) FROM account;

-- Statements that arrive together are one transaction, unless they say otherwise.
INSERT INTO account VALUES (3, 1) \; INSERT INTO account VALUES (4, 1) \; INSERT INTO account VALUES (3, 1);
SELECT count(*) FROM account;
INSERT INTO account VALUES (3, 1) \; SELECT count(*) FROM account \; DELETE FROM account WHERE id = 3;
INSERT INTO account VALUES (3, 1) \; COMMIT \; INSERT INTO account VALUES (4, 1) \; INSERT INTO account VALUES (3, 1);
SELECT * FROM account ORDER BY id;

-- A row that a transaction made, changed and deleted by itself.
BEGIN;
INSERT INTO account VALUES (5, 5);
UPDATE account SET balance = 6 WHERE id = 5;
UPDATE account SET id = 6 WHERE id = 5;
INSERT INTO account VALUES (5, 7);
DELETE FROM account WHERE id = 6;
SELECT * FROM account WHERE id > 4 ORDER BY id;
COMMIT;
SELECT * FROM account ORDER BY id;

-- The isolation level.
SHOW transaction_isolation;
BEGIN ISOLATION LEVEL REPEATABLE READ;
SHOW transaction_isolation;
SELECT count(*) FROM account;
SET TRANSACTION ISOLATION LEVEL READ COMMITTED;
ROLLBACK;
BEGIN;
SET TRANSACTION ISOLATION LEVEL REPEATABLE READ;
SHOW transaction_isolation;
COMMIT;
START TRANSACTION ISOLATION LEVEL READ COMMITTED;
SHOW transaction_isolation;
COMMIT;
SHOW transaction_isolation;
BEGIN ISOLATION LEVEL READ UNCOMMITTED;
SHOW transaction_isolation;
SELECT count(*) FROM account;
SET TRANSACTION ISOLATION LEVEL READ COMMITTED;
ROLLBACK;

-- VACUUM needs to be alone.
BEGIN;
VACUUM;
ROLLBACK;
VACUUM;
SELECT * FROM account ORDER BY id;

-- Words at the wrong time are only warnings.
COMMIT;
ROLLBACK;
BEGIN;
BEGIN;
COMMIT;
