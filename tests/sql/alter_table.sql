-- Tables that change: their columns, names, defaults, keys and checks.

CREATE TABLE pet (id int PRIMARY KEY, name text);
INSERT INTO pet VALUES (1, 'Rex'), (2, 'Tom');

-- A new column has its default in the rows that are there.
ALTER TABLE pet ADD COLUMN age int;
ALTER TABLE pet ADD legs int NOT NULL DEFAULT 4, ADD kind varchar(5) DEFAULT 'dog' CHECK (kind <> '');
SELECT * FROM pet ORDER BY id;
ALTER TABLE pet ADD COLUMN age int;
ALTER TABLE pet ADD COLUMN IF NOT EXISTS age int UNIQUE, ADD COLUMN IF NOT EXISTS tail bool;
ALTER TABLE pet ADD owner int NOT NULL;
ALTER TABLE pet ADD xmin int;
ALTER TABLE pet ADD chip int UNIQUE DEFAULT 7;
ALTER TABLE pet ADD chip int CHECK (chip > 7) DEFAULT 7;
ALTER TABLE pet ADD chip int DEFAULT 'x';
ALTER TABLE pet ADD chip int DEFAULT true;
ALTER TABLE pet ADD chip int DEFAULT id;
ALTER TABLE pet ADD chip int DEFAULT 1 / 0;
ALTER TABLE pet ADD chip nosuch;
ALTER TABLE pet ADD chip int NULL NOT NULL;
ALTER TABLE pet ADD chip int CHECK (nosuch > 0);
ALTER TABLE pet ADD chip int PRIMARY KEY;
ALTER TABLE pet ADD chip int UNIQUE, ADD CHECK (chip > id);
INSERT INTO pet VALUES (3, 'Kit', 1, DEFAULT, DEFAULT, true, 5), (4, 'Kat', 1, DEFAULT, DEFAULT, true, 5);
INSERT INTO pet VALUES (3, 'Kit', 1, DEFAULT, DEFAULT, true, 2);
INSERT INTO pet VALUES (3, 'Kit', 1, DEFAULT, DEFAULT, true, 5) RETURNING *;

-- A column goes with all indexes, keys and checks that it is in, also if others are in them too.
ALTER TABLE pet DROP COLUMN age, DROP tail RESTRICT;
ALTER TABLE pet DROP COLUMN IF EXISTS age;
ALTER TABLE pet DROP COLUMN nosuch;
ALTER TABLE pet DROP xmin;
CREATE INDEX pet_kind_name ON pet (kind, name);
ALTER TABLE pet DROP kind CASCADE;
DROP INDEX pet_kind_name;
ALTER TABLE pet DROP chip;
INSERT INTO pet VALUES (0, 'Kat', 4);
SELECT * FROM pet ORDER BY id;
ALTER TABLE pet DROP legs, ADD legs text DEFAULT 'four';
SELECT * FROM pet ORDER BY id;

-- The type of a column
CREATE TABLE item (id int PRIMARY KEY, price int DEFAULT 5 CHECK (price > 0), size text DEFAULT '7', at date);
INSERT INTO item VALUES (1, 10, '3', '2026-01-02'), (2, DEFAULT, DEFAULT, NULL);
ALTER TABLE item ALTER price TYPE bigint, ALTER COLUMN at SET DATA TYPE timestamp;
SELECT * FROM item ORDER BY id;
INSERT INTO item VALUES (3, 5000000000);
ALTER TABLE item ALTER price TYPE int;
ALTER TABLE item ALTER price TYPE text;
ALTER TABLE item ALTER price TYPE date;
ALTER TABLE item ALTER size TYPE int;
ALTER TABLE item ALTER size TYPE int USING true;
ALTER TABLE item ALTER size TYPE int USING size::int;
ALTER TABLE item ALTER size DROP DEFAULT, ALTER size TYPE int USING size::int * id;
SELECT * FROM item ORDER BY id;
ALTER TABLE item ALTER size TYPE boolean USING size > 5, ALTER id TYPE bigint USING id - size;
SELECT * FROM item ORDER BY id;
ALTER TABLE item ALTER id TYPE int USING 1;
ALTER TABLE item ALTER id TYPE int USING NULL;
ALTER TABLE item ALTER id TYPE int USING nosuch;
ALTER TABLE item ALTER id TYPE int USING 1 / 0;
ALTER TABLE item ALTER id TYPE int, ALTER id TYPE text;
ALTER TABLE item ALTER id TYPE nosuch;
ALTER TABLE item ALTER nosuch TYPE int;
ALTER TABLE item ALTER xmin TYPE int;
ALTER TABLE item ALTER price TYPE bigint USING price * -1;
ALTER TABLE item DROP CONSTRAINT item_price_check, ALTER price TYPE varchar(3) USING price;
ALTER TABLE item ALTER price TYPE varchar(3) USING price::varchar(3);
ALTER TABLE item DROP CONSTRAINT item_price_check, ALTER price TYPE varchar(3) USING price::varchar(3);
INSERT INTO item (id) VALUES (9) RETURNING price || '!';

CREATE TABLE narrow (a smallint CHECK (a <> '7' AND a + 1.5 > 0), b varchar(5) CHECK (length(b) < 5 OR b = 'fives'));
INSERT INTO narrow VALUES (1, 'four'), (2, 'fives');
ALTER TABLE narrow ALTER a TYPE bigint, ALTER b TYPE text;
ALTER TABLE narrow ALTER b TYPE varchar(5);
INSERT INTO narrow VALUES (7, 'x');
INSERT INTO narrow VALUES (8, 'longs');
ALTER TABLE narrow DROP CONSTRAINT narrow_b_check, ALTER b TYPE char(7), ADD CHECK (b <> 'four   ');
ALTER TABLE narrow DROP CONSTRAINT narrow_b_check, ALTER b TYPE char(7), ADD CHECK (b <> 'five   ');
SELECT a, b || '!' FROM narrow ORDER BY a;

-- A default gives what it says, even if a type before had no room for that. A quoted literal is of the first type.
CREATE TABLE plan (id int, a real DEFAULT 0.1, b numeric(8, 2) DEFAULT 1.555, c int DEFAULT 5,
  d timestamp DEFAULT '2026-01-02 03:04:05', e varchar(3) DEFAULT 'abcdef', f text DEFAULT '5', g text DEFAULT NULL);
ALTER TABLE plan ALTER a TYPE double precision, ALTER b TYPE numeric(8, 3), ALTER c TYPE text, ALTER d TYPE date,
  ALTER e TYPE varchar(10);
INSERT INTO plan VALUES (1) RETURNING *;
ALTER TABLE plan ALTER c TYPE int USING 0, ALTER d TYPE timestamp, ALTER g TYPE int USING 0;
INSERT INTO plan VALUES (2) RETURNING *;
ALTER TABLE plan ALTER f TYPE int USING 0;

-- Defaults, and columns that are never NULL
ALTER TABLE item ALTER at SET DEFAULT '2026-05-06', ALTER price SET DEFAULT 1 + 1, ALTER size DROP DEFAULT;
INSERT INTO item (id) VALUES (10) RETURNING *;
ALTER TABLE item ALTER price DROP DEFAULT, ALTER price SET NOT NULL;
INSERT INTO item (id) VALUES (11);
ALTER TABLE item ALTER size SET NOT NULL;
ALTER TABLE item ALTER price DROP NOT NULL, ALTER at SET DEFAULT NULL;
INSERT INTO item (id) VALUES (11) RETURNING *;
ALTER TABLE item ALTER id DROP NOT NULL;
ALTER TABLE item ALTER id SET DEFAULT 'x';
ALTER TABLE item ALTER id SET DEFAULT true;
ALTER TABLE item ALTER id SET DEFAULT price;
ALTER TABLE item ALTER id SET DEFAULT count(*);
ALTER TABLE item ALTER nosuch SET DEFAULT 1;
ALTER TABLE item ALTER nosuch DROP NOT NULL;
ALTER TABLE item ALTER xmin SET NOT NULL;

-- Keys and checks
CREATE TABLE seat (hall int, place int, who text);
INSERT INTO seat VALUES (1, 1, 'ann'), (1, 2, 'bob'), (2, 1, NULL);
ALTER TABLE seat ADD UNIQUE (place);
ALTER TABLE seat ADD PRIMARY KEY (who);
ALTER TABLE seat ADD PRIMARY KEY (hall, place), ADD UNIQUE (who), ADD UNIQUE (who), ADD CONSTRAINT much CHECK (hall < 9);
INSERT INTO seat VALUES (1, 2, 'cid');
INSERT INTO seat VALUES (3, 2, 'ann');
INSERT INTO seat VALUES (9, 2, 'cid');
INSERT INTO seat VALUES (3, NULL, 'cid');
ALTER TABLE seat ADD PRIMARY KEY (who);
ALTER TABLE seat ADD CHECK (place < 2);
ALTER TABLE seat ADD CHECK (place);
ALTER TABLE seat ADD CHECK (place > 'x');
ALTER TABLE seat ADD CHECK (place > who);
ALTER TABLE seat ADD CONSTRAINT much UNIQUE (place);
ALTER TABLE seat ADD CONSTRAINT much CHECK (place > 0);
ALTER TABLE seat ADD CONSTRAINT pet UNIQUE (place, who);
ALTER TABLE seat ADD UNIQUE (nosuch);
ALTER TABLE seat ADD UNIQUE (place, place);
ALTER TABLE seat DROP CONSTRAINT nosuch;
ALTER TABLE seat DROP CONSTRAINT IF EXISTS nosuch, DROP CONSTRAINT much, DROP CONSTRAINT seat_pkey;
INSERT INTO seat VALUES (9, 2, 'cid'), (9, 2, 'dan');
INSERT INTO seat VALUES (NULL, 2, 'eve');
ALTER TABLE seat DROP CONSTRAINT seat_who_key, DROP CONSTRAINT seat_who_key1, ADD CONSTRAINT seat_who_key UNIQUE (place, who);
INSERT INTO seat VALUES (1, 2, 'dan');
INSERT INTO seat VALUES (1, 3, 'dan');

-- An index can become a key.
CREATE UNIQUE INDEX by_who ON seat (who, hall);
CREATE INDEX by_hall ON seat (hall);
ALTER TABLE seat ADD PRIMARY KEY USING INDEX by_who;
DELETE FROM seat WHERE who IS NULL;
ALTER TABLE seat ADD PRIMARY KEY USING INDEX by_who;
INSERT INTO seat VALUES (1, 4, 'dan');
INSERT INTO seat VALUES (1, 5, 'dan'), (1, 5, NULL);
ALTER TABLE seat ADD CONSTRAINT one UNIQUE USING INDEX by_hall;
ALTER TABLE seat ADD CONSTRAINT one UNIQUE USING INDEX seat_pkey;
ALTER TABLE seat ADD CONSTRAINT one UNIQUE USING INDEX pet_pkey;
ALTER TABLE seat ADD CONSTRAINT one UNIQUE USING INDEX pet;
ALTER TABLE seat ADD CONSTRAINT one UNIQUE USING INDEX nosuch;
CREATE UNIQUE INDEX by_name ON pet (name);
ALTER TABLE seat ADD UNIQUE USING INDEX by_name;
ALTER TABLE pet ADD UNIQUE USING INDEX by_name;
INSERT INTO pet VALUES (9, 'Rex');
CREATE TABLE no (a int, UNIQUE USING INDEX by_name);

-- Names
ALTER TABLE seat RENAME COLUMN who TO "Who";
ALTER TABLE seat ADD CONSTRAINT short CHECK ("Who" <> 'x' AND seat.place > 0);
ALTER TABLE seat RENAME "Who" TO guest;
INSERT INTO seat VALUES (7, 7, 'x');
INSERT INTO seat VALUES (7, 7, NULL);
ALTER TABLE seat RENAME nosuch TO who;
ALTER TABLE seat RENAME guest TO place;
ALTER TABLE seat RENAME guest TO guest;
ALTER TABLE seat RENAME guest TO xmin;
ALTER TABLE seat RENAME xmin TO guest;
ALTER TABLE seat RENAME TO pet;
ALTER TABLE seat RENAME TO seat;
ALTER TABLE seat RENAME TO chair;
SELECT * FROM seat;
SELECT * FROM chair WHERE hall = 1 ORDER BY place;
INSERT INTO chair VALUES (7, -7, 'y');
ALTER TABLE chair RENAME CONSTRAINT short TO seat_pkey;
ALTER TABLE chair RENAME CONSTRAINT short TO by_hall;
ALTER TABLE chair RENAME CONSTRAINT seat_pkey TO pet;
ALTER TABLE chair RENAME CONSTRAINT seat_pkey TO chair_pkey;
ALTER TABLE chair RENAME CONSTRAINT nosuch TO short;
INSERT INTO chair VALUES (1, 9, 'dan');
ALTER INDEX by_hall RENAME TO hall_only;
DROP INDEX by_hall;
DROP INDEX hall_only;
ALTER INDEX by_who RENAME TO pet;
ALTER INDEX by_who RENAME TO chair_pkey;
INSERT INTO chair VALUES (1, 9, 'dan');
ALTER INDEX IF EXISTS nosuch RENAME TO short;
ALTER INDEX nosuch RENAME TO short;
ALTER INDEX by_name RENAME TO name_only;
ALTER INDEX name_only RENAME TO name_only;
ALTER TABLE name_only RENAME TO name_only;
ALTER INDEX seat RENAME TO chair;
ALTER INDEX chair RENAME TO chairs;
ALTER TABLE chairs RENAME TO chair;
CREATE TABLE seat (a int, UNIQUE (a));

-- What isn't there
ALTER TABLE nosuch ADD a int;
ALTER TABLE IF EXISTS nosuch ADD a int, DROP b;
ALTER TABLE IF EXISTS nosuch RENAME a TO b;
ALTER TABLE nosuch RENAME TO other;

-- The order is not that of the text: what goes, types, new columns, NOT NULL, keys, checks and defaults
CREATE TABLE step (id int PRIMARY KEY, a int DEFAULT 1, b text DEFAULT 'b');
INSERT INTO step VALUES (1, 2, 'x'), (2, 3, 'y');
ALTER TABLE step ADD CHECK (c > 0), ADD UNIQUE (c), ALTER c SET NOT NULL, ADD c int;
UPDATE step SET a = NULL WHERE id = 2;
ALTER TABLE step ADD CHECK (c = 1), ALTER c SET NOT NULL, ADD c int DEFAULT 1;
ALTER TABLE step ALTER b SET DEFAULT 5, ALTER b DROP DEFAULT, ALTER b TYPE int USING id * 10, DROP a, ADD a text DEFAULT 'new';
SELECT * FROM step ORDER BY id;
INSERT INTO step (id) VALUES (3) RETURNING *;
ALTER TABLE step ADD PRIMARY KEY (b, id), DROP CONSTRAINT step_pkey;
INSERT INTO step (id) VALUES (3);
ALTER TABLE step DROP a, DROP a;
ALTER TABLE step DROP a, ALTER a TYPE int;
ALTER TABLE step ALTER b TYPE text USING a, DROP a, DROP id;
SELECT * FROM step ORDER BY b;

-- Which mistake comes first
CREATE TABLE pair (a int, b int);
INSERT INTO pair VALUES (NULL, 1), (1, 1), (1, 1);
ALTER TABLE pair ADD PRIMARY KEY (a);
ALTER TABLE pair ADD PRIMARY KEY (a), ALTER b TYPE text;
ALTER TABLE pair ADD UNIQUE (b), ADD CHECK (b > 5);
ALTER TABLE pair ADD UNIQUE (b), ADD CHECK (b > 5), ALTER a TYPE bigint;
ALTER TABLE pair ALTER b SET NOT NULL, ADD CHECK (b > 5), ALTER a SET NOT NULL;

-- A transaction can take all of it back.
BEGIN;
ALTER TABLE pair ADD c text DEFAULT 'c', DROP a;
INSERT INTO pair VALUES (2, 'd');
SELECT * FROM pair ORDER BY b, c;
ALTER TABLE pair RENAME TO other;
ALTER TABLE other RENAME c TO d;
CREATE INDEX other_d ON other (d);
CREATE TABLE pair (x int);
SELECT d FROM other WHERE d = 'd';
ROLLBACK;
SELECT * FROM pair ORDER BY a;
SELECT * FROM other;
BEGIN;
ALTER TABLE pair DROP b;
ALTER TABLE pair ADD b text;
INSERT INTO pair VALUES (5, 'five');
COMMIT;
SELECT * FROM pair ORDER BY a, b;

-- A table can lose all of its columns, but not its rows.
ALTER TABLE pair DROP a, DROP b;
SELECT count(*) FROM pair;
INSERT INTO pair DEFAULT VALUES;
SELECT * FROM pair;
ALTER TABLE pair ADD a int DEFAULT 1;
SELECT * FROM pair;
CREATE TABLE nothing ();
ALTER TABLE nothing ADD a int DEFAULT 1 / 0;
ALTER TABLE nothing ADD a int NOT NULL DEFAULT NULL, ADD b int CHECK (b > 1) DEFAULT 1;
ALTER TABLE nothing DROP a, DROP b;
INSERT INTO nothing DEFAULT VALUES;
SELECT count(*) FROM nothing;

-- Numbers go on, and new ones are given in the order of the rows.
CREATE TABLE log (id serial, what text);
INSERT INTO log (what) VALUES ('a'), ('b');
ALTER TABLE log ADD more int;
INSERT INTO log (what) VALUES ('c') RETURNING *;
BEGIN;
ALTER TABLE log DROP more;
INSERT INTO log (what) VALUES ('d') RETURNING *;
ROLLBACK;
INSERT INTO log (what) VALUES ('e') RETURNING *;
ALTER TABLE log ADD n serial, ADD m bigint GENERATED ALWAYS AS IDENTITY;
INSERT INTO log (what) VALUES ('f');
SELECT * FROM log ORDER BY id;

-- What was prepared before goes on as long as its columns stay the same.
PREPARE all_of AS SELECT * FROM log WHERE id = $1;
PREPARE one AS INSERT INTO log (what) VALUES ($1);
ALTER TABLE log RENAME what TO name;
EXECUTE all_of(1);
ALTER TABLE log RENAME name TO what;
EXECUTE all_of(1);
ALTER TABLE log ADD later int;
EXECUTE all_of(1);
EXECUTE one('g');
ALTER TABLE log DROP later, ALTER what TYPE varchar(9);
EXECUTE all_of(1);
ALTER TABLE log ALTER what TYPE text;
EXECUTE all_of(1);
DEALLOCATE ALL;

-- The other ways to write it
ALTER TABLE ONLY public.log RENAME COLUMN n TO n2;
ALTER TABLE public.log * ALTER n2 SET NOT NULL;
ALTER TABLE log RENAME n2 TO n, ADD d int;
ALTER TABLE log;
EXPLAIN ALTER TABLE log ADD a int;
ALTER TABLE log ADD;
ALTER TABLE log ALTER n;

-- Which of two taken keys an error names: those of columns that got another type come last, constraints before indexes
CREATE TABLE rekeyed (a int PRIMARY KEY, b varchar(3) UNIQUE, c int, d int UNIQUE);
CREATE UNIQUE INDEX rekeyed_plain ON rekeyed (c);
INSERT INTO rekeyed VALUES (1, 'x', 1, 1);
INSERT INTO rekeyed VALUES (1, 'x', 1, 1);
ALTER TABLE rekeyed ALTER a TYPE int;
INSERT INTO rekeyed VALUES (1, 'x', 1, 1);
ALTER TABLE rekeyed ALTER b TYPE varchar(9);
INSERT INTO rekeyed VALUES (1, 'x', 1, 1);
INSERT INTO rekeyed VALUES (1, 'x', 1, 2);
INSERT INTO rekeyed VALUES (1, 'x', 2, 2);
ALTER TABLE rekeyed ALTER c TYPE bigint, ALTER d TYPE bigint;
INSERT INTO rekeyed VALUES (1, 'x', 1, 1);
INSERT INTO rekeyed VALUES (2, 'x', 1, 1);
INSERT INTO rekeyed VALUES (2, 'y', 1, 1);
SELECT * FROM rekeyed;
DROP TABLE rekeyed;
