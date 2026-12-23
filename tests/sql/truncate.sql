-- All rows of one or more tables at once, and the numbers of their columns
CREATE TABLE item (id serial PRIMARY KEY, name text UNIQUE, price int CHECK (price > 0));
CREATE TABLE note (id int GENERATED ALWAYS AS IDENTITY, body text);
CREATE INDEX note_body ON note (body);
INSERT INTO item (name, price) VALUES ('ale', 1), ('bun', 2), ('cod', 3);
INSERT INTO note (body) VALUES ('one'), ('two');
TRUNCATE item;
SELECT * FROM item;
SELECT count(*) FROM note;

-- Its keys, its checks and its numbers stay
INSERT INTO item (name, price) VALUES ('ale', 1) RETURNING *;
INSERT INTO item (name, price) VALUES ('ale', 1);
INSERT INTO item (name, price) VALUES ('bun', 0);

-- The numbers begin anew if that is what it says
TRUNCATE TABLE item, note RESTART IDENTITY;
INSERT INTO item (name) VALUES ('ale'), ('bun') RETURNING *;
INSERT INTO note (body) VALUES ('three') RETURNING *;
TRUNCATE TABLE ONLY item, public.note * CONTINUE IDENTITY RESTRICT;
INSERT INTO item (name) VALUES ('ale') RETURNING *;
INSERT INTO note (body) VALUES ('four') RETURNING *;
TRUNCATE item, item CASCADE;
SELECT count(*) FROM item;

-- In a transaction. No number comes twice after a ROLLBACK.
INSERT INTO item (name) VALUES ('ale') RETURNING *;
BEGIN;
INSERT INTO item (name) VALUES ('bun') RETURNING *;
TRUNCATE item;
INSERT INTO item (name) VALUES ('cod') RETURNING *;
SELECT * FROM item;
ROLLBACK;
SELECT * FROM item;
INSERT INTO item (name) VALUES ('dip') RETURNING *;
BEGIN;
INSERT INTO item (name) VALUES ('egg') RETURNING *;
TRUNCATE item RESTART IDENTITY;
INSERT INTO item (name) VALUES ('fig') RETURNING *;
ALTER TABLE item ADD COLUMN size int DEFAULT 5;
INSERT INTO item (name) VALUES ('gin') RETURNING *;
ROLLBACK;
INSERT INTO item (name) VALUES ('ham') RETURNING *;
BEGIN;
ALTER TABLE item ADD COLUMN size int DEFAULT 5;
TRUNCATE item;
INSERT INTO item (name) VALUES ('ice') RETURNING *;
COMMIT;
INSERT INTO item (name) VALUES ('jam') RETURNING *;

-- What is prepared goes on
PREPARE everything AS SELECT * FROM item;
EXECUTE everything;
TRUNCATE item;
EXECUTE everything;

-- What it isn't for
TRUNCATE nosuch;
TRUNCATE item, nosuch;
TRUNCATE note_body;
TRUNCATE item, item_pkey;
TRUNCATE;
TRUNCATE TABLE;
TRUNCATE IF EXISTS item;
TRUNCATE item RESTART;
TRUNCATE item RESTART IDENTITY CONTINUE IDENTITY;
TRUNCATE item RESTRICT CASCADE;
TRUNCATE item CASCADE RESTART IDENTITY;
EXPLAIN TRUNCATE item;
PREPARE empty AS TRUNCATE item;
SELECT count(*) FROM note;
