-- Tables come and go with their transaction, like rows.

BEGIN;
CREATE TABLE note (id int PRIMARY KEY, words text);
CREATE INDEX note_words ON note (words);
INSERT INTO note VALUES (1, 'gone soon');
SELECT * FROM note;
ROLLBACK;
SELECT * FROM note;

-- So the names are free again, also that of the index.
CREATE TABLE note (id int UNIQUE, more int);
CREATE INDEX note_words ON note (more);
INSERT INTO note VALUES (1, 10);
BEGIN;
DROP TABLE note;
SELECT * FROM note;
ROLLBACK;
SELECT * FROM note;
INSERT INTO note VALUES (1, 11);

-- Another table with the same name, whose constraints are its own.
BEGIN;
DROP TABLE note;
CREATE TABLE note (id int, words text CHECK (words <> ''));
INSERT INTO note VALUES (1, 'one'), (1, 'two');
COMMIT;
INSERT INTO note VALUES (2, '');
SELECT * FROM note ORDER BY words;

-- An error undoes the definitions before it too.
BEGIN;
CREATE TABLE other (id int);
SELECT 1 / 0;
CREATE TABLE third (id int);
COMMIT;
SELECT * FROM other;
CREATE TABLE other (id int) \; INSERT INTO other VALUES (1) \; SELECT nothing;
SELECT * FROM other;

-- Made and dropped by one transaction
BEGIN;
CREATE TABLE other (id int);
DROP TABLE other;
CREATE TABLE other (word text);
COMMIT;
SELECT * FROM other;

-- What is there, and what isn't.
CREATE TABLE note (id int);
CREATE TABLE IF NOT EXISTS note (id int);
CREATE TABLE other_name (id int, CONSTRAINT note CHECK (id > 0));
CREATE INDEX note ON other (word);
DROP TABLE nowhere;
DROP TABLE IF EXISTS nowhere, other;
DROP TABLE other_name, nowhere;
SELECT * FROM other_name;
DROP INDEX nowhere;
DROP INDEX IF EXISTS nowhere;
DROP TABLE note, other_name;
SELECT * FROM note;

-- An index can come and go in a transaction too.
CREATE TABLE note (id serial PRIMARY KEY, a int, b int UNIQUE);
INSERT INTO note (a, b) VALUES (1, 1), (2, 2);
CREATE INDEX note_a ON note (a);
CREATE UNIQUE INDEX note_both ON note (a, b);
BEGIN;
DROP INDEX note_a, note_both;
CREATE UNIQUE INDEX note_a ON note (a);
SELECT * FROM note ORDER BY a;
INSERT INTO note (a) VALUES (2);
ROLLBACK;
INSERT INTO note (a) VALUES (2);
BEGIN;
DROP INDEX note_a;
INSERT INTO note (a, b) VALUES (3, 3);
COMMIT;
DROP INDEX note_a;
BEGIN;
DROP INDEX IF EXISTS note_a, note_both, note_both;
DROP INDEX note_both;
ROLLBACK;
BEGIN;
DROP INDEX note_pkey;
ROLLBACK;
BEGIN;
DROP INDEX note;
ROLLBACK;
BEGIN;
CREATE INDEX note_a ON note (a);
CREATE INDEX IF NOT EXISTS note_a ON note (a);
CREATE INDEX note_a ON note (a);
ROLLBACK;
CREATE INDEX note_a ON note (a) \; CREATE INDEX ON note (b) \; DROP INDEX note_a;
DROP INDEX note_b_idx;
\startpipeline
CREATE INDEX note_a ON note (a);
SELECT 1 / 0;
\endpipeline
CREATE INDEX note_a ON note (a);
\startpipeline
DROP INDEX note_a;
SELECT 1 / 0;
\endpipeline
DROP INDEX note_a;
SELECT * FROM note ORDER BY id;
