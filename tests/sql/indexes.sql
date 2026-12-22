-- An index changes how rows are found, and never which.

CREATE TABLE part (id int, colour text, size int);
INSERT INTO part VALUES (1, 'red', 5), (2, 'red', 7), (3, 'blue', 5), (4, NULL, 5), (5, 'red', NULL),
  (6, 'blue', 9), (7, 'red', 5);

-- Without an index.
SELECT id FROM part WHERE colour = 'red' AND size = 5 ORDER BY id;
SELECT id FROM part WHERE size = 5 AND id > 1 ORDER BY id;
SELECT id FROM part WHERE colour = 'red' OR size = 9 ORDER BY id;
SELECT id FROM part WHERE size BETWEEN 6 AND 9 ORDER BY id;
SELECT id FROM part WHERE colour IS NULL;
SELECT size FROM part WHERE colour <> 'red' ORDER BY size LIMIT 2;

-- With some.
CREATE INDEX ON part (colour, size);
CREATE INDEX ON part (size);
SELECT id FROM part WHERE colour = 'red' AND size = 5 ORDER BY id;
SELECT id FROM part WHERE size = 5 AND id > 1 ORDER BY id;
SELECT id FROM part WHERE colour = 'red' OR size = 9 ORDER BY id;
SELECT id FROM part WHERE size BETWEEN 6 AND 9 ORDER BY id;
SELECT id FROM part WHERE colour IS NULL;
SELECT size FROM part WHERE colour <> 'red' ORDER BY size LIMIT 2;

-- A key that no value can equal, and two conditions that can't both be met.
SELECT id FROM part WHERE size = NULL;
SELECT id FROM part WHERE size = 5 AND size = 7;
SELECT id FROM part WHERE size = 5000000000;
SELECT id FROM part WHERE size = 5.5::double precision;

-- What a transaction takes back leaves the index too.
BEGIN;
UPDATE part SET size = 100 WHERE id = 1;
INSERT INTO part VALUES (8, 'red', 5);
DELETE FROM part WHERE id = 7;
SELECT id FROM part WHERE size = 5 ORDER BY id;
SELECT id FROM part WHERE size = 100;
ROLLBACK;
SELECT id FROM part WHERE size = 5 ORDER BY id;
SELECT id FROM part WHERE size = 100;

-- A new index on old rows, and a row that changes its key twice.
UPDATE part SET size = 6 WHERE id = 1;
UPDATE part SET size = 5 WHERE id = 1;
CREATE INDEX part_id ON part (id);
SELECT id, size FROM part WHERE id = 1;
SELECT id FROM part WHERE size = 5 ORDER BY id;
VACUUM;
SELECT id FROM part WHERE size = 5 ORDER BY id;
DROP INDEX part_id;
SELECT id, size FROM part WHERE id = 1;
