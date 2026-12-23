-- What version 0.1.0 was told, to write the two logs beside this file. `older.rs` opens them and says how they came to be.

CREATE TABLE every_type (
  id integer PRIMARY KEY,
  yes boolean,
  small smallint,
  whole integer,
  large bigint,
  real_one double precision,
  words text,
  short varchar(5),
  bytes bytea,
  name uuid,
  day date,
  moment timestamp,
  world timestamptz
);
INSERT INTO every_type VALUES
  (1, true, -32768, -2147483648, -9223372036854775808, 'NaN', '', 'äöü€😀', '\x', '00000000-0000-0000-0000-000000000000',
    '-infinity', '-infinity', '-infinity'),
  (2, false, 32767, 2147483647, 9223372036854775807, '-Infinity', 'two
lines and a ''quote''', 'five5',
    '\x00ff0001', 'ffffffff-ffff-ffff-ffff-ffffffffffff', 'infinity', 'infinity', 'infinity'),
  (3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
  (4, true, 0, 0, 0, 1e-300, 'zero', '', '\x00', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', '2000-02-29',
    '1999-12-31 23:59:59.999999', '2026-03-29 01:30:00.5+02'),
  (5, true, 1, 1, 1, 0.1, 'one', 'a', '\x01', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a12', '0044-03-15 BC',
    '0001-01-01 00:00:00 BC', '4000-01-01 00:00:00+00');

-- A key that is a number from a sequence, one of two columns, checks with and without a name, and defaults to work out
CREATE TABLE city (
  id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  name varchar(40) NOT NULL,
  country text DEFAULT 'Ja' || 'pan',
  people bigint CHECK (people >= 0),
  share double precision DEFAULT 0.5::float8 / 2,
  opened date DEFAULT '2000-01-01'::date + 31,
  CONSTRAINT a_part CHECK (share > 0.1 AND share <= 1.0 OR share IS NULL),
  UNIQUE (country, name)
);
CREATE INDEX city_people ON city (people);
CREATE UNIQUE INDEX city_opened ON city (opened, name);
INSERT INTO city (name, people) VALUES ('Tokyo', 14000000), ('Osaka', 2700000), ('Kyoto', 1400000);
INSERT INTO city (name, country, people, share, opened) VALUES ('Oslo', 'Norway', 700000, 0.9, NULL), ('Rome', NULL, NULL, NULL, '0001-01-01');

-- A transaction of several statements, and one that is undone. The number that it took is gone.
BEGIN;
UPDATE city SET people = people + 1 WHERE country = 'Japan';
DELETE FROM city WHERE name = 'Kyoto';
INSERT INTO city (name, country) VALUES ('Lima', 'Peru');
COMMIT;
BEGIN;
INSERT INTO city (name) VALUES ('Nowhere');
UPDATE city SET people = 0;
ROLLBACK;

-- Names that need quotes, a table without a key, one without a column that is ever set, and two that go away
CREATE TABLE "Odd ""name""" ("a b" serial, "Ü" text NOT NULL DEFAULT 'ü', "select" boolean DEFAULT true);
INSERT INTO "Odd ""name""" ("a b", "Ü") VALUES (DEFAULT, 'x'), (DEFAULT, 'y'), (10, DEFAULT);
CREATE TABLE gone (id int PRIMARY KEY, other text UNIQUE);
INSERT INTO gone VALUES (1, 'a'), (2, 'b');
CREATE TABLE plain (n int);
INSERT INTO plain SELECT n FROM generate_series(1, 200) AS n;
DELETE FROM plain WHERE n % 3 = 0;
DROP TABLE gone;

-- One of the two logs was written anew here.
VACUUM;

-- What came after that
CREATE TABLE gone (other text, id int);
INSERT INTO gone VALUES ('again', 1);
UPDATE city SET share = share / 2 + 0.25 WHERE id <= 2;
UPDATE city SET name = 'Roma', country = 'Italy' WHERE name = 'Rome';
DELETE FROM city WHERE name = 'Oslo';
INSERT INTO city (name, country) VALUES ('Oslo', 'Norway') ON CONFLICT DO NOTHING;
INSERT INTO city (name, country, people) VALUES ('Lima', 'Peru', 10) ON CONFLICT (country, name) DO UPDATE SET people = excluded.people;
CREATE INDEX plain_n ON plain (n);
UPDATE plain SET n = -n WHERE n > 190;
DELETE FROM every_type WHERE id = 5;
INSERT INTO every_type (id, words) VALUES (6, repeat('long ', 1000));
