-- SAVEPOINT, ROLLBACK TO and RELEASE in one session. tests/random_schedules.py has them beside other sessions.

CREATE TABLE t (id int PRIMARY KEY, v int CHECK (v < 1000));
INSERT INTO t VALUES (1, 10), (2, 20);

-- What was done behind one comes back, and what was done before it stays.
BEGIN;
INSERT INTO t VALUES (3, 30);
SAVEPOINT a;
INSERT INTO t VALUES (4, 40);
UPDATE t SET v = v + 1;
DELETE FROM t WHERE id = 1;
SELECT * FROM t ORDER BY id;
ROLLBACK TO SAVEPOINT a;
SELECT * FROM t ORDER BY id;
-- It is still there, so that works again and again.
UPDATE t SET v = 0;
ROLLBACK TO a;
SELECT * FROM t ORDER BY id;
UPDATE t SET v = v + 5 WHERE id = 3;
COMMIT;
SELECT * FROM t ORDER BY id;

-- A ROLLBACK takes back everything, whatever was released.
BEGIN;
SAVEPOINT a;
DELETE FROM t;
RELEASE SAVEPOINT a;
SELECT count(*) FROM t;
ROLLBACK;
SELECT count(*) FROM t;

-- An error behind one doesn't end the transaction.
BEGIN;
INSERT INTO t VALUES (5, 50);
SAVEPOINT a;
INSERT INTO t VALUES (6, 60);
INSERT INTO t VALUES (6, 61);
SELECT 1;
SAVEPOINT b;
RELEASE a;
ROLLBACK TO b;
ROLLBACK TO a;
SELECT id FROM t ORDER BY id;
nonsense;
ROLLBACK TO a;
UPDATE t SET v = 1000 WHERE id = 5;
ROLLBACK TO a;
SELECT * FROM nothing;
ROLLBACK TO a;
RELEASE a;
COMMIT;
SELECT id FROM t ORDER BY id;
-- Without the way back it does.
BEGIN;
SAVEPOINT a;
DELETE FROM t WHERE id = 5;
SELECT 1 / 0;
COMMIT;
SELECT id FROM t ORDER BY id;

-- One in another. RELEASE takes those behind it along, and so does ROLLBACK TO.
BEGIN;
SAVEPOINT a;
UPDATE t SET v = 1 WHERE id = 1;
SAVEPOINT b;
UPDATE t SET v = 2 WHERE id = 1;
SAVEPOINT c;
UPDATE t SET v = 3 WHERE id = 1;
ROLLBACK TO b;
SELECT v FROM t WHERE id = 1;
ROLLBACK TO c;
ROLLBACK TO b;
SAVEPOINT c;
UPDATE t SET v = 4 WHERE id = 1;
RELEASE b;
SELECT v FROM t WHERE id = 1;
ROLLBACK TO c;
ROLLBACK TO a;
SELECT v FROM t WHERE id = 1;
ROLLBACK;
-- What is released belongs to the one before.
BEGIN;
SAVEPOINT a;
INSERT INTO t VALUES (7, 70);
SAVEPOINT b;
INSERT INTO t VALUES (8, 80);
RELEASE b;
INSERT INTO t VALUES (8, 81);
ROLLBACK TO a;
SELECT id FROM t ORDER BY id;
COMMIT;

-- The same name again means the newest one, and the one before comes back once that is released.
BEGIN;
SAVEPOINT a;
INSERT INTO t VALUES (7, 1);
SAVEPOINT a;
INSERT INTO t VALUES (8, 2);
ROLLBACK TO a;
SELECT id, v FROM t WHERE id > 5 ORDER BY id;
RELEASE a;
ROLLBACK TO a;
SELECT id, v FROM t WHERE id > 5 ORDER BY id;
RELEASE a;
RELEASE a;
COMMIT;

-- Names, as tools write them.
BEGIN;
SAVEPOINT "a-B 1";
savepoint Mixed;
rollback to mIXED;
ROLLBACK TO "Mixed";
ROLLBACK TO mixed;
ROLLBACK TO SAVEPOINT "a-B 1"; RELEASE SAVEPOINT "a-B 1" /* and that was it */;
ROLLBACK TO mixed;
ROLLBACK;
BEGIN;
SAVEPOINT s1 \; INSERT INTO t VALUES (9, 9) \; ROLLBACK TO SAVEPOINT s1 \; RELEASE SAVEPOINT s1;
SAVEPOINT savepoint;
ROLLBACK WORK TO savepoint;
ROLLBACK TRANSACTION TO SAVEPOINT savepoint;
RELEASE savepoint;
SAVEPOINT release;
RELEASE release;
SELECT count(*) FROM t WHERE id = 9;
SAVEPOINT to;
ROLLBACK;
BEGIN;
SAVEPOINT of_a_name_that_has_more_than_the_sixty_three_bytes_it_can_have_at_most;
RELEASE of_a_name_that_has_more_than_the_sixty_three_bytes_it_can_have_a;
COMMIT;
SAVEPOINT;
RELEASE SAVEPOINT a.b;
COMMIT TO a;
ROLLBACK TO a AND CHAIN;
PREPARE p AS SAVEPOINT a;

-- They need a transaction with a BEGIN.
SAVEPOINT a;
RELEASE a;
ROLLBACK TO a;
INSERT INTO t VALUES (9, 9) \; SAVEPOINT a \; INSERT INTO t VALUES (10, 10);
SELECT count(*) FROM t WHERE id > 8;
BEGIN;
RELEASE a;
COMMIT;
BEGIN;
SAVEPOINT a;
COMMIT;
BEGIN;
ROLLBACK TO a;
COMMIT;
-- A second BEGIN is only a warning, and they stay.
BEGIN;
SAVEPOINT a;
BEGIN;
RELEASE a;
COMMIT;

-- A table that was made behind one is gone, and its name is free.
BEGIN;
SAVEPOINT a;
CREATE TABLE n (id int PRIMARY KEY, w text);
INSERT INTO n VALUES (1, 'one');
ROLLBACK TO a;
SELECT * FROM n;
ROLLBACK TO a;
CREATE TABLE n (other text UNIQUE);
INSERT INTO n VALUES ('two');
SAVEPOINT b;
DROP TABLE n;
CREATE TABLE n (id int);
INSERT INTO n VALUES (3);
SELECT * FROM n;
ROLLBACK TO b;
SELECT * FROM n;
INSERT INTO n VALUES ('two');
ROLLBACK TO b;
INSERT INTO n VALUES ('four');
COMMIT;
SELECT * FROM n ORDER BY other;

-- One that was there before is as it was.
BEGIN;
SAVEPOINT a;
DROP TABLE n;
SELECT * FROM n;
ROLLBACK TO a;
INSERT INTO n VALUES ('five');
SAVEPOINT b;
ALTER TABLE n ADD COLUMN more int DEFAULT 7;
ALTER TABLE n RENAME TO m;
UPDATE m SET more = 8 WHERE other = 'five';
SELECT * FROM m ORDER BY other;
ROLLBACK TO b;
SELECT * FROM n ORDER BY other;
SELECT * FROM m;
ROLLBACK TO b;
TRUNCATE n;
SELECT count(*) FROM n;
INSERT INTO n VALUES ('five');
ROLLBACK TO b;
SELECT count(*) FROM n;
DELETE FROM n WHERE other = 'two';
COMMIT;
SELECT * FROM n ORDER BY other;

-- One that was made before a savepoint and changed after it.
BEGIN;
CREATE TABLE k (id int);
INSERT INTO k VALUES (1), (2);
SAVEPOINT a;
ALTER TABLE k ADD COLUMN more text NOT NULL DEFAULT 'x';
INSERT INTO k VALUES (3, 'y');
SELECT * FROM k ORDER BY id;
ROLLBACK TO a;
INSERT INTO k VALUES (4);
SELECT * FROM k ORDER BY id;
COMMIT;
SELECT * FROM k ORDER BY id;

-- Indexes. A unique one that is gone refuses nothing, and one that is back does.
BEGIN;
SAVEPOINT a;
CREATE UNIQUE INDEX k_id ON k (id);
INSERT INTO k VALUES (4);
ROLLBACK TO a;
INSERT INTO k VALUES (4);
CREATE UNIQUE INDEX k_id ON k (id);
ROLLBACK TO a;
CREATE UNIQUE INDEX k_id ON k (id);
RELEASE a;
COMMIT;
INSERT INTO k VALUES (4);
BEGIN;
SAVEPOINT a;
DROP INDEX k_id;
INSERT INTO k VALUES (4);
SELECT * FROM k WHERE id = 4;
ROLLBACK TO a;
INSERT INTO k VALUES (4);
ROLLBACK TO a;
SELECT * FROM k WHERE id = 4;
COMMIT;
CREATE INDEX k_id ON k (id);
CREATE INDEX k_more ON k (id);

-- A number that was taken stays taken, but RESTART IDENTITY is undone.
CREATE TABLE c (id serial, v text);
BEGIN;
INSERT INTO c (v) VALUES ('a');
SAVEPOINT a;
INSERT INTO c (v) VALUES ('b'), ('c');
ROLLBACK TO a;
INSERT INTO c (v) VALUES ('d');
SAVEPOINT b;
TRUNCATE c RESTART IDENTITY;
INSERT INTO c (v) VALUES ('e');
SELECT * FROM c;
ROLLBACK TO b;
INSERT INTO c (v) VALUES ('f');
SELECT * FROM c ORDER BY id;
COMMIT;

-- A sequence never goes back to a number, but its definition does, and with it where RESTART had set it.
CREATE SEQUENCE q;
CREATE TABLE u (id serial, v int);
BEGIN;
SELECT nextval('q');
SAVEPOINT a;
SELECT nextval('q'), nextval('q');
SELECT setval('q', 10);
ROLLBACK TO a;
SELECT currval('q'), lastval();
SELECT nextval('q');
ALTER SEQUENCE q RESTART 100;
SELECT nextval('q');
ROLLBACK TO a;
SELECT nextval('q');
ALTER SEQUENCE q INCREMENT 5 MAXVALUE 1000;
SELECT nextval('q');
SAVEPOINT b;
ALTER SEQUENCE q OWNED BY u.v;
SELECT nextval('q');
ROLLBACK TO b;
SELECT nextval('q');
ROLLBACK TO a;
SELECT nextval('q');
CREATE SEQUENCE r START 7;
SELECT nextval('r');
ALTER SEQUENCE q RENAME TO s;
SELECT currval('s'), last_value FROM s;
ROLLBACK TO a;
SELECT nextval('s');
ROLLBACK TO a;
SELECT currval('r');
ROLLBACK TO a;
SELECT currval('q');
SELECT nextval('q'), lastval();
DROP SEQUENCE q;
CREATE SEQUENCE q START 50;
SELECT nextval('q');
ROLLBACK TO a;
SELECT nextval('q');
COMMIT;
SELECT nextval('q'), last_value FROM q;
BEGIN;
INSERT INTO u (v) VALUES (1) RETURNING id;
SAVEPOINT a;
INSERT INTO u (v) VALUES (2) RETURNING id;
ALTER TABLE u DROP COLUMN id;
ALTER TABLE u ADD COLUMN id serial;
INSERT INTO u (v) VALUES (3) RETURNING id;
SELECT currval('u_id_seq');
ROLLBACK TO a;
INSERT INTO u (v) VALUES (4) RETURNING id;
ALTER SEQUENCE u_id_seq RESTART 20 INCREMENT 2;
INSERT INTO u (v) VALUES (5), (6) RETURNING id;
SAVEPOINT b;
DISCARD SEQUENCES;
ROLLBACK TO b;
SELECT currval('u_id_seq');
ROLLBACK TO a;
INSERT INTO u (v) VALUES (7) RETURNING id;
COMMIT;
SELECT * FROM u ORDER BY id;
DROP TABLE u;
DROP SEQUENCE q;

-- Settings go back too, but the names of prepared statements stay.
SET application_name = 'outside';
BEGIN;
SET application_name = 'before';
SAVEPOINT a;
SET application_name = 'behind';
SET statement_timeout = '9s';
PREPARE p AS SELECT 5 AS five;
SAVEPOINT b;
RESET ALL;
SHOW application_name;
ROLLBACK TO b;
SHOW application_name;
SELECT 1 / 0;
ROLLBACK TO a;
SHOW application_name;
SHOW statement_timeout;
EXECUTE p;
SET application_name = 'released';
RELEASE a;
SHOW application_name;
COMMIT;
SHOW application_name;
BEGIN;
SAVEPOINT a;
SET application_name = 'gone';
RELEASE a;
ROLLBACK;
SHOW application_name;

-- The isolation level can't change behind one, and a snapshot stays the same.
BEGIN;
SAVEPOINT a;
SET TRANSACTION ISOLATION LEVEL REPEATABLE READ;
ROLLBACK TO a;
SET TRANSACTION ISOLATION LEVEL READ COMMITTED;
RELEASE a;
SET TRANSACTION ISOLATION LEVEL REPEATABLE READ;
SAVEPOINT a;
SHOW transaction_isolation;
UPDATE t SET v = v + 1;
ROLLBACK TO a;
SELECT * FROM t ORDER BY id;
SET TRANSACTION ISOLATION LEVEL READ COMMITTED;
ROLLBACK TO a;
UPDATE t SET v = v + 1 WHERE id = 1;
COMMIT;
SELECT * FROM t ORDER BY id;

-- What can't run in a transaction is an error like any other.
BEGIN;
SAVEPOINT a;
VACUUM;
ROLLBACK TO a;
DISCARD ALL;
ROLLBACK TO a;
SELECT count(*) FROM t;
COMMIT;

-- psql can set one before each statement by itself.
\set ON_ERROR_ROLLBACK on
BEGIN;
INSERT INTO t VALUES (20, 1);
INSERT INTO t VALUES (20, 2);
SELECT * FROM nothing;
nonsense;
INSERT INTO t VALUES (21, 1);
SAVEPOINT mine;
INSERT INTO t VALUES (22, 1);
ROLLBACK TO mine;
RELEASE mine;
COMMIT;
SELECT * FROM t WHERE id >= 20 ORDER BY id;
\unset ON_ERROR_ROLLBACK

DROP TABLE t, n, k, c;
