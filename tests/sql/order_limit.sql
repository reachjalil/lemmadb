-- ORDER BY, LIMIT, OFFSET and DISTINCT, with and without an index to help.

CREATE TABLE runner (id int PRIMARY KEY, team text, points int);
INSERT INTO runner VALUES (1, 'red', 30), (2, 'blue', NULL), (3, 'red', 10), (4, NULL, 30), (5, 'blue', 20),
  (6, 'blue', NULL);

-- NULLs come last, and first if the order is descending. Either can be asked for.
SELECT id, points FROM runner ORDER BY points, id;
SELECT id, points FROM runner ORDER BY points DESC, id;
SELECT id, points FROM runner ORDER BY points NULLS FIRST, id;
SELECT id, points FROM runner ORDER BY points DESC NULLS LAST, id DESC;

-- Several keys, each with a direction of its own.
SELECT team, points, id FROM runner ORDER BY team DESC, points, id DESC;

-- A key can be an expression, a place in the select list, a name there, or a column that isn't shown.
SELECT id FROM runner ORDER BY -points, id;
SELECT team, id FROM runner ORDER BY 1, 2 DESC;
SELECT id, 100 - points AS missing FROM runner ORDER BY missing, id;
SELECT id FROM runner ORDER BY team IS NULL DESC, id;
SELECT id AS points FROM runner ORDER BY points;

-- LIMIT and OFFSET.
SELECT id FROM runner ORDER BY id LIMIT 2;
SELECT id FROM runner ORDER BY id LIMIT 2 OFFSET 3;
SELECT id FROM runner ORDER BY id OFFSET 4;
SELECT id FROM runner ORDER BY id LIMIT 0;
SELECT id FROM runner ORDER BY id LIMIT 100 OFFSET 100;
SELECT id FROM runner ORDER BY id LIMIT NULL OFFSET NULL;
SELECT id FROM runner ORDER BY id LIMIT 1 + 1;
SELECT id FROM runner ORDER BY id LIMIT -1;
SELECT id FROM runner ORDER BY id OFFSET -1;

-- The first few by a key, with ties and NULLs among them. An index may change the way there and not the answer.
SELECT points, id FROM runner ORDER BY points, id LIMIT 3;
SELECT points FROM runner ORDER BY points LIMIT 5;
SELECT points FROM runner WHERE id <> 3 ORDER BY points DESC LIMIT 3;
SELECT points FROM runner WHERE points > 10 ORDER BY points LIMIT 2;
CREATE INDEX runner_points ON runner (points);
SELECT points, id FROM runner ORDER BY points, id LIMIT 3;
SELECT points FROM runner ORDER BY points LIMIT 5;
SELECT points FROM runner WHERE id <> 3 ORDER BY points DESC LIMIT 3;
SELECT points FROM runner WHERE points > 10 ORDER BY points LIMIT 2;

-- The index follows changes, and forgets what is gone.
UPDATE runner SET points = 5 WHERE id = 1;
DELETE FROM runner WHERE id = 3;
SELECT points FROM runner ORDER BY points LIMIT 2;
SELECT id FROM runner WHERE points = 30;
SELECT id FROM runner WHERE points = 10;
SELECT id FROM runner WHERE points IS NULL ORDER BY id;

-- DISTINCT comes before ORDER BY and LIMIT.
SELECT DISTINCT team FROM runner ORDER BY team DESC LIMIT 2;
SELECT DISTINCT points IS NULL AS unknown FROM runner ORDER BY unknown;
SELECT DISTINCT team FROM runner ORDER BY points;

-- Keys that name nothing.
SELECT id FROM runner ORDER BY 2;
SELECT id FROM runner ORDER BY 0;
SELECT id FROM runner ORDER BY colour;
SELECT id AS x, points AS x FROM runner ORDER BY x;
SELECT id FROM runner ORDER BY id LIMIT 'x';
SELECT id FROM runner ORDER BY id LIMIT id;
