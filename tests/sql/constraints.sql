-- NOT NULL, CHECK, UNIQUE and PRIMARY KEY, and the names they get.

CREATE TABLE person (
  id int PRIMARY KEY,
  email text UNIQUE,
  age int CHECK (age >= 0),
  height int NOT NULL,
  shoe int CONSTRAINT "small feet" CHECK (shoe < 50),
  CHECK (age < height OR height = 0),
  UNIQUE (age, shoe)
);
INSERT INTO person VALUES (1, 'a@example.com', 30, 170, 40);

INSERT INTO person VALUES (1, 'b@example.com', 31, 170, 40);
INSERT INTO person VALUES (2, 'a@example.com', 31, 170, 40);
INSERT INTO person VALUES (2, 'b@example.com', -1, 170, 40);
INSERT INTO person VALUES (2, 'b@example.com', 31, NULL, 40);
INSERT INTO person VALUES (2, 'b@example.com', 31, 170, 60);
INSERT INTO person VALUES (2, 'b@example.com', 31, 20, 40);
INSERT INTO person VALUES (2, 'b@example.com', 30, 170, 40);
INSERT INTO person (email, height) VALUES ('b@example.com', 170);

-- A check that is unknown is met, and a unique key with a NULL in it equals no other.
INSERT INTO person VALUES (2, NULL, NULL, 170, NULL), (3, NULL, NULL, 170, NULL);
INSERT INTO person VALUES (4, 'd@example.com', 30, 170, NULL), (5, 'e@example.com', 30, 170, NULL);
SELECT * FROM person ORDER BY id;

-- With several faults in one row, NOT NULL comes first, then the checks by name, then the keys.
INSERT INTO person VALUES (1, 'a@example.com', -1, NULL, 60);
INSERT INTO person VALUES (1, 'a@example.com', -1, 170, 60);
INSERT INTO person VALUES (1, 'a@example.com', 30, 170, 40);
CREATE TABLE late (a int UNIQUE, b int PRIMARY KEY);
INSERT INTO late VALUES (1, 1);
INSERT INTO late VALUES (1, 1);

-- Two rows of one statement can break a key as well.
INSERT INTO late VALUES (2, 2), (3, 3), (4, 2);
SELECT * FROM late;

-- A key of several columns.
CREATE TABLE visit (person int, day int, what text, PRIMARY KEY (person, day));
INSERT INTO visit VALUES (1, 1, 'x'), (1, 2, 'x'), (2, 1, 'x');
INSERT INTO visit VALUES (1, 2, 'y');
INSERT INTO visit VALUES (1, NULL, 'y');
UPDATE visit SET day = 1 WHERE person = 1 AND day = 2;

-- A unique index is a constraint too, once the rows that are there allow it.
CREATE TABLE plate (code text);
INSERT INTO plate VALUES ('a'), ('b'), ('a');
CREATE UNIQUE INDEX plate_code ON plate (code);
DELETE FROM plate WHERE code = 'a';
CREATE UNIQUE INDEX plate_code ON plate (code);
INSERT INTO plate VALUES ('b');
DROP INDEX plate_code;
INSERT INTO plate VALUES ('b');
SELECT count(*) FROM plate;

-- The index of a constraint stays as long as the constraint does.
DROP INDEX late_pkey;

-- Definitions that make no sense.
CREATE TABLE twice (a int, a int);
CREATE TABLE twice (a int, xmin int);
CREATE TABLE twice (a int PRIMARY KEY, b int PRIMARY KEY);
CREATE TABLE twice (a int, UNIQUE (b));
CREATE TABLE twice (a int, UNIQUE (a, a));
CREATE TABLE twice (a int CHECK (a));
CREATE TABLE twice (a int CHECK (b > 0));
CREATE TABLE twice (a int CHECK (count(*) > 0));
CREATE TABLE twice (a int DEFAULT 'x');
CREATE TABLE twice (a int DEFAULT 'x'::text);
CREATE TABLE twice (a int, b int DEFAULT a);

-- Names that are taken, and names that aren't there.
CREATE TABLE late (a int);
CREATE TABLE IF NOT EXISTS late (a int);
CREATE INDEX late ON plate (code);
CREATE INDEX plate_code ON plate (code);
CREATE INDEX plate_code ON late (a);
CREATE INDEX IF NOT EXISTS plate_code ON plate (code);
CREATE INDEX ON plate (colour);
CREATE INDEX ON saucer (code);
DROP INDEX saucer;
DROP INDEX IF EXISTS saucer;
DROP INDEX late;
DROP TABLE late, saucer;
SELECT count(*) FROM late;
DROP TABLE IF EXISTS late, saucer;
SELECT count(*) FROM late;

-- A name that needs quotes has them in the detail of an error too, where a list of columns has to be clear.
CREATE TABLE "Order" ("No." int PRIMARY KEY, "select" int, name text, UNIQUE ("select", name));
INSERT INTO "Order" VALUES (1, 1, 'a');
INSERT INTO "Order" VALUES (1, 2, 'a');
INSERT INTO "Order" VALUES (2, 1, 'a');
INSERT INTO "Order" VALUES (NULL, 1, 'b');
SELECT * FROM "Order";
