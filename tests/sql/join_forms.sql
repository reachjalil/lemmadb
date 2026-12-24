-- USING and NATURAL, RIGHT and FULL joins, and joins in parentheses.

CREATE TABLE a (id int PRIMARY KEY, x int, s text);
CREATE TABLE b (id bigint, y int, s varchar(5));
CREATE TABLE c (id smallint, x int, z int);
CREATE INDEX ON b (id);
INSERT INTO a VALUES (1, 10, 'one'), (2, 20, 'two'), (3, NULL, NULL), (5, 50, 'five');
INSERT INTO b VALUES (1, 100, 'one'), (2, 200, 'zwei'), (4, 400, 'four'), (NULL, 0, NULL), (2, 201, 'two');
INSERT INTO c VALUES (1, 10, 7), (4, 40, 8), (NULL, 50, 9);

-- A right join also gives each right row that has no match, and a full join those of both sides.
SELECT a.id, b.id, y FROM a RIGHT JOIN b ON a.id = b.id ORDER BY y;
SELECT a.id, b.id, y FROM a FULL JOIN b ON a.id = b.id ORDER BY a.id, y;
SELECT a.id, b.id FROM a RIGHT OUTER JOIN b ON a.id = b.id AND a.x > 10 AND b.y < 201 ORDER BY 1, 2, y;
SELECT a.id, b.id FROM a FULL OUTER JOIN b ON a.id = b.id AND a.x > 10 AND b.y < 201 ORDER BY 1, 2, y;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id AND a.x * 10 < b.y ORDER BY 1, 2, y;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id WHERE a.id IS NULL ORDER BY y;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id WHERE b.id IS NULL ORDER BY 1, y;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id WHERE a.x > 10 ORDER BY 1, y;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id WHERE b.y > 100 ORDER BY 1, y;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id WHERE false;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id ORDER BY a.id, y LIMIT 3;
SELECT a.id, b.y FROM a FULL JOIN b ON false ORDER BY 1, 2;
SELECT count(*), count(a.id), count(b.y) FROM a FULL JOIN b ON true;
SELECT count(*), count(a.id), count(b.y) FROM a FULL JOIN b ON a.id = b.id AND 1 = 2;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id + 1 ORDER BY 1, 2;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id < b.id;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = 1;
SELECT a.id, b.id FROM a FULL JOIN b ON a.id = b.id OR a.x = b.y;

-- Several outer joins: each one has all rows of those before it.
SELECT a.id, b.id, c.id, z FROM a RIGHT JOIN b ON a.id = b.id RIGHT JOIN c ON b.id = c.id ORDER BY z;
SELECT a.id, b.id, c.id, z FROM a LEFT JOIN b ON a.id = b.id RIGHT JOIN c ON b.id = c.id AND y > 5 ORDER BY z;
SELECT a.id, b.id, c.id FROM a FULL JOIN b ON a.id = b.id FULL JOIN c ON c.id = b.id ORDER BY 1, 2, 3, y;
SELECT a.id, b.id, c.id FROM a JOIN c ON false FULL JOIN b ON a.id = b.id ORDER BY y;
SELECT a.id, b.id, c.id FROM a FULL JOIN b ON a.id = b.id JOIN c ON c.id = b.id ORDER BY 3, y;
SELECT a.id, b.id, z FROM a FULL JOIN b ON a.id = b.id LEFT JOIN c ON c.id = a.id WHERE z IS NULL ORDER BY 1, y;
SELECT a.id, b.id, c.id FROM a, b FULL JOIN c ON b.id = c.id WHERE a.id < 3 ORDER BY 1, y, z;
SELECT a.id, b.id, c.id FROM a, b RIGHT JOIN c ON b.id = c.id WHERE a.id < 3 ORDER BY 1, z;
SELECT a.id, c.id FROM a, b LEFT JOIN c ON a.id = c.id;

-- USING makes one column of two, and * shows it first.
SELECT * FROM a JOIN b USING (id) ORDER BY y;
SELECT * FROM a LEFT JOIN b USING (id) ORDER BY id, y;
SELECT * FROM a RIGHT JOIN b USING (id) ORDER BY y;
SELECT * FROM a FULL JOIN b USING (id) ORDER BY id, y;
SELECT * FROM a FULL JOIN b USING (s, id) ORDER BY id, x;
SELECT id, a.id, b.id, a.*, b.* FROM a FULL JOIN b USING (id) ORDER BY 1, y;
SELECT id, s FROM a JOIN b USING (id);
SELECT * FROM a JOIN c USING (id, x);
SELECT * FROM a JOIN c USING (x) JOIN b ON b.id = a.id;
SELECT * FROM a JOIN b USING (id) JOIN c USING (id);
SELECT * FROM a JOIN b USING (id) JOIN c USING (x);
SELECT * FROM a LEFT JOIN b USING (id) LEFT JOIN c USING (id) ORDER BY id, y;
SELECT * FROM a FULL JOIN b USING (id) FULL JOIN c USING (id) ORDER BY id, y, z;
SELECT id, a.id, b.id, c.id FROM a FULL JOIN b USING (id) FULL JOIN c USING (id) ORDER BY 1, y, z;
SELECT * FROM a, b JOIN c USING (id) WHERE a.id < 3 ORDER BY a.id;
SELECT id FROM a FULL JOIN b USING (id) WHERE id > 2 ORDER BY id;
SELECT j.id, a.x FROM a JOIN b USING (id) AS j ORDER BY y;
SELECT j.*, y FROM a FULL JOIN b USING (id, s) AS j ORDER BY j.id, y;

-- Its type is the common one, as in a UNION.
SELECT pg_typeof(id), pg_typeof(s), id + 3000000000 AS large FROM a JOIN b USING (id, s);
SELECT pg_typeof(id), pg_typeof(s), id + 3000000000 AS large FROM b LEFT JOIN a USING (id, s) WHERE y = 0;
SELECT DISTINCT pg_typeof(id), pg_typeof(s) FROM b RIGHT JOIN a USING (s, id);
SELECT DISTINCT pg_typeof(id), pg_typeof(s) FROM b FULL JOIN a USING (s, id);
SELECT DISTINCT pg_typeof(id) FROM a FULL JOIN c USING (id);

-- NATURAL uses all names that are on both sides. If there are none, each row goes with each.
SELECT * FROM a NATURAL JOIN b ORDER BY y;
SELECT * FROM a NATURAL LEFT JOIN b ORDER BY id;
SELECT * FROM a NATURAL RIGHT JOIN b ORDER BY y;
SELECT * FROM a NATURAL FULL JOIN b ORDER BY id, y;
SELECT * FROM a NATURAL INNER JOIN c;
SELECT * FROM a NATURAL JOIN (SELECT 1 AS other) AS q ORDER BY id;
SELECT * FROM a NATURAL LEFT JOIN (SELECT 1 AS other WHERE false) AS q ORDER BY id;

-- What can't be joined so.
SELECT * FROM a JOIN b USING (nothing);
SELECT * FROM a JOIN b USING (x);
SELECT * FROM a JOIN b USING (y);
SELECT * FROM a JOIN b USING (id, s, id);
SELECT * FROM a JOIN (SELECT 1 AS id, 2 AS id) AS d USING (id);
SELECT * FROM (SELECT 1 AS id, 2 AS id) AS d NATURAL JOIN a;
SELECT * FROM a JOIN (SELECT 'x'::text AS id) AS d USING (id);
SELECT * FROM a NATURAL JOIN (SELECT true AS id) AS d;
SELECT id FROM a JOIN b ON a.id = b.id;
SELECT id FROM a JOIN b USING (id) JOIN c ON true;
SELECT * FROM a JOIN b USING (id) AS a;
SELECT * FROM a JOIN b USING (id) AS j JOIN c AS j ON true;
SELECT * FROM a JOIN b USING ();
SELECT * FROM a JOIN b USING (a.id);
SELECT * FROM a JOIN b;
SELECT * FROM a NATURAL JOIN b ON true;
SELECT * FROM a NATURAL CROSS JOIN b;
SELECT * FROM a CROSS JOIN b ON true;
SELECT * FROM a OUTER JOIN b ON true;

-- Parentheses say which join comes first. Without them, an ON belongs to the last JOIN that has none yet.
SELECT a.id, b.id, y FROM ((a JOIN b ON a.id = b.id)) ORDER BY y;
SELECT a.id, b.id, c.id FROM ((a JOIN b ON a.id = b.id) LEFT JOIN c ON c.id = a.id) ORDER BY y;
SELECT a.id, b.id, c.id FROM a LEFT JOIN (b JOIN c ON b.id = c.id) ON a.id = b.id ORDER BY 1;
SELECT a.id, b.id, c.id FROM a LEFT JOIN b JOIN c ON b.id = c.id ON a.id = b.id ORDER BY 1;
SELECT a.id, b.id, c.id FROM a LEFT JOIN b LEFT JOIN c ON b.id = c.id ON a.id = b.id ORDER BY 1, y;
SELECT a.id, b.id, c.id FROM a LEFT JOIN b NATURAL JOIN c ON a.id = b.id ORDER BY 1;
SELECT a.id, b.id, c.id FROM a JOIN b CROSS JOIN c ON b.id = c.id ORDER BY 1;
SELECT a.id, b.id, c.id FROM a RIGHT JOIN (b LEFT JOIN c ON b.id = c.id) ON a.id = c.id ORDER BY y;
SELECT a.id, b.id, c.id FROM a RIGHT JOIN (b RIGHT JOIN c ON b.id = c.id) ON a.id = b.id ORDER BY z;
SELECT a.id, b.id, c.id FROM a FULL JOIN (b FULL JOIN c ON b.id = c.id) ON a.id = c.id ORDER BY 1, y, z;
SELECT a.id, b.id, c.id FROM a LEFT JOIN (b JOIN c ON b.id = c.id AND y > 100) ON a.id = b.id WHERE a.id < 3 ORDER BY 1;
SELECT a.id, b.id, z FROM a JOIN (b LEFT JOIN c ON b.id = c.id) ON a.id = b.id WHERE z IS NULL ORDER BY y;
SELECT count(*) FROM c, (a JOIN b USING (id));
SELECT * FROM (a JOIN b USING (id)), (SELECT 1 AS one) AS o ORDER BY y;
SELECT * FROM ((SELECT id FROM a) JOIN b USING (id)) ORDER BY y;
SELECT * FROM ((SELECT id FROM a) AS q JOIN b USING (id)) ORDER BY y;
SELECT * FROM (((SELECT id FROM a) UNION (SELECT id FROM b)) AS u JOIN c USING (id)) ORDER BY id;
SELECT a.id FROM a LEFT JOIN (b JOIN c ON a.id = c.id) ON a.id = b.id;
SELECT * FROM (a);
SELECT * FROM (a) AS q;
SELECT * FROM (a, c);
SELECT * FROM ((a JOIN b USING (id)) AS j);

-- A source without columns has rows all the same, also as a table, on each side of each join.
CREATE TABLE bare ();
INSERT INTO bare DEFAULT VALUES;
SELECT a.id, y FROM a JOIN (b RIGHT JOIN (SELECT) n ON true) ON a.id = b.id ORDER BY 1, 2;
SELECT a.id, y FROM a JOIN (b NATURAL RIGHT JOIN bare) AS j ON a.id = j.id ORDER BY 1, 2;
SELECT a.id, y FROM a LEFT JOIN (b RIGHT JOIN bare ON b.y > 100) ON a.id = b.id ORDER BY 1, 2;
SELECT a.id, y FROM a RIGHT JOIN bare ON a.id = 1 JOIN b ON b.id = a.id ORDER BY 1, 2;
SELECT a.id, y FROM bare RIGHT JOIN a ON a.id > 1 RIGHT JOIN (SELECT WHERE false) n ON true RIGHT JOIN b ON a.id = b.id ORDER BY 1, 2;
SELECT a.id, y FROM a FULL JOIN (bare RIGHT JOIN (SELECT) n ON false JOIN b ON true) ON a.id = b.id ORDER BY 1, 2;
SELECT FROM bare RIGHT JOIN (SELECT UNION ALL SELECT) n ON true;
INSERT INTO c (z) SELECT a.id FROM a JOIN (b RIGHT JOIN bare ON true) ON a.id = b.id WHERE y = 100 RETURNING z;
DELETE FROM c WHERE z = 1;

-- An alias hides the names inside.
SELECT * FROM (a JOIN b ON a.id = b.id) AS j ORDER BY y;
SELECT j.x, y, j.* FROM (a JOIN b USING (id)) AS j ORDER BY y;
SELECT * FROM (a JOIN b USING (id)) AS j (p, q) ORDER BY p, y;
SELECT * FROM (a JOIN b USING (id)) AS a JOIN c ON c.id = a.id;
SELECT * FROM (a FULL JOIN b USING (id)) AS j LEFT JOIN c USING (id) ORDER BY id, y;
SELECT * FROM ((a JOIN c USING (id)) AS j JOIN b USING (id)) AS k (one, two) WHERE k.one = 1;
SELECT a.x FROM (a JOIN b USING (id)) AS j;
SELECT u.x FROM (a AS u JOIN b USING (id)) AS j;
SELECT j.s FROM (a JOIN b USING (id)) AS j;
SELECT j.nothing FROM (a JOIN b USING (id)) AS j;
SELECT * FROM (a JOIN b USING (id)) AS j (p, q, r, s, t, u);
SELECT * FROM (a JOIN b USING (id)) JOIN a ON true;

-- Groups, and what a primary key decides.
SELECT id, count(*) FROM a FULL JOIN b USING (id) GROUP BY id ORDER BY id;
SELECT id, x, count(*) FROM a LEFT JOIN b USING (id) GROUP BY a.id ORDER BY id;
SELECT x, count(y) FROM (a LEFT JOIN b USING (s)) AS j GROUP BY x ORDER BY x;
SELECT a.x, count(*) FROM b LEFT JOIN (a JOIN c ON a.id = c.id) ON b.id = a.id GROUP BY a.id ORDER BY 1;
SELECT max(id), count(DISTINCT s) FROM a NATURAL FULL JOIN b;
SELECT a.id FROM a FULL JOIN b USING (id) GROUP BY id;
SELECT id FROM a JOIN b USING (id) GROUP BY a.x;
SELECT id FROM a FULL JOIN b USING (id) GROUP BY a.x;
SELECT j.id FROM (a JOIN b USING (id)) AS j GROUP BY j.y;

-- Subqueries that use what a join has made.
SELECT id, (SELECT max(z) FROM c AS d (i, x, z) WHERE d.i = id) FROM a FULL JOIN b USING (id) ORDER BY id, y;
SELECT id FROM a FULL JOIN b USING (id) WHERE EXISTS (SELECT 1 FROM c AS d (i, x, z) WHERE d.i = id) ORDER BY id;
SELECT a.id, (SELECT count(*) FROM b FULL JOIN c ON b.id = c.id AND b.id = a.id) FROM a ORDER BY 1;
SELECT a.id, (SELECT count(c.id) FROM b LEFT JOIN (c JOIN a AS d USING (id)) ON b.id = c.id WHERE b.id = a.id) FROM a ORDER BY 1;

-- A recursive query can stand on that side of an outer join that has all of its rows.
WITH RECURSIVE r (id) AS (SELECT 1 UNION ALL SELECT id + 1 FROM a NATURAL JOIN r) SELECT * FROM r;
WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a RIGHT JOIN r ON a.id = n WHERE n < 4) SELECT * FROM r;
WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM (b JOIN r ON b.id = n) LEFT JOIN a ON a.id = n) SELECT * FROM r;
WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r RIGHT JOIN a ON a.id = n) SELECT * FROM r;
WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM a FULL JOIN r ON a.id = n) SELECT * FROM r;
WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM b JOIN r ON true RIGHT JOIN a ON a.id = n) SELECT * FROM r;
