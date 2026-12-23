-- UPDATE and DELETE.

CREATE TABLE item (id int PRIMARY KEY, name text, amount int, spare int);
INSERT INTO item VALUES (1, 'nut', 10, 0), (2, 'bolt', 20, 5), (3, 'gear', 30, NULL), (4, 'cog', NULL, 1);

-- Every expression reads the row as it was, so two columns can change places.
UPDATE item SET amount = spare, spare = amount WHERE id = 2;
SELECT * FROM item WHERE id = 2;
UPDATE item SET amount = amount + 1, name = upper(name) WHERE id = 1 RETURNING id, name, amount;

-- A condition that is unknown changes nothing.
UPDATE item SET spare = 99 WHERE amount > 5;
UPDATE item SET spare = 7 WHERE id = 100 RETURNING id;
SELECT * FROM item ORDER BY id;

-- An alias, a default and a NULL.
CREATE TABLE lamp (id int, watts int DEFAULT 40);
INSERT INTO lamp VALUES (1, 60), (2, 75), (3, 100);
UPDATE lamp AS l SET watts = DEFAULT WHERE l.id = 1;
UPDATE lamp SET watts = NULL WHERE id = 2;
SELECT * FROM lamp ORDER BY id;

-- A unique key is checked row by row. Moving all keys up runs into the next row, and moving them down doesn't.
CREATE TABLE place (n int PRIMARY KEY);
INSERT INTO place VALUES (1), (2), (3);
UPDATE place SET n = n + 1;
SELECT * FROM place ORDER BY n;
UPDATE place SET n = n - 1;
SELECT * FROM place ORDER BY n;

-- A row may keep its own key, and take one that has just become free.
UPDATE place SET n = n WHERE n = 1;
DELETE FROM place WHERE n = 2;
UPDATE place SET n = 2 WHERE n = 1;
UPDATE place SET n = 0 WHERE n = 2;
SELECT * FROM place ORDER BY n;

-- If one row fails, no row is changed.
UPDATE item SET amount = 100 / (id - 3);
UPDATE item SET amount = 2147483647 + spare WHERE id < 3;
SELECT id, amount FROM item ORDER BY id;

-- The new row is checked like an inserted one.
CREATE TABLE seat (id int PRIMARY KEY, taken int NOT NULL CHECK (taken BETWEEN 0 AND 2));
INSERT INTO seat VALUES (1, 0), (2, 2);
UPDATE seat SET taken = taken + 1;
UPDATE seat SET taken = NULL WHERE id = 1;
UPDATE seat SET id = 2 WHERE id = 1;
SELECT * FROM seat ORDER BY id;

-- DELETE gives back what it took.
DELETE FROM item WHERE amount IS NULL RETURNING id, name;
DELETE FROM item AS i WHERE i.id IN (1, 100) RETURNING *;
DELETE FROM item WHERE id = 100;
SELECT id FROM item ORDER BY id;
DELETE FROM item;
SELECT count(*) FROM item;

-- What can't be meant.
UPDATE lamp SET watts = 1, watts = 2;
UPDATE lamp SET colour = 1;
UPDATE lamp SET lamp.watts = 1;
UPDATE lamp AS l SET l.watts = 1;
UPDATE lamp AS l SET lamp.watts = 1;
UPDATE lamp SET watts.colour = 1;
UPDATE lamp SET watts = 'bright';
UPDATE lamp SET watts = 'bright'::text;
UPDATE lamp SET watts = 1 WHERE watts;
DELETE FROM lamp WHERE colour = 1;
DELETE FROM torch;
