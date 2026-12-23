-- Behind an alias, a list can give the columns other names.
CREATE TABLE city (id int PRIMARY KEY, name text);
INSERT INTO city VALUES (1, 'Rome'), (2, 'Oslo'), (3, 'Lima');
SELECT * FROM (SELECT 1, 'x') AS s (a, b);
SELECT a, "?column?" FROM (SELECT 1, 'x') s (a);
SELECT * FROM (VALUES (1, 'one'), (2, 'two')) AS v (number, word) WHERE number = 2;
SELECT c.key, c.name FROM city AS c (key) WHERE key > 1 ORDER BY key;
SELECT c.* FROM city c (key, "Town") ORDER BY "Town" DESC LIMIT 1;
SELECT n, g.n * 2 AS twice FROM generate_series(1, 2) AS g (n);
SELECT one.x, two.z FROM city AS one (x, y) JOIN city AS two (x, z) ON one.x = two.x + 1 ORDER BY 1;
SELECT x, count(*) FROM city c (x, y) GROUP BY x HAVING count(*) > 0 ORDER BY x DESC;
SELECT * FROM (SELECT 1 AS a) AS t (year);
SELECT * FROM (SELECT 1 UNION SELECT 2) AS s (n) ORDER BY n;

-- The old names are gone.
SELECT id FROM city AS c (key);
SELECT city.id FROM city AS c (key);
SELECT x FROM city AS one (x, y) JOIN city AS two (x, z) ON one.x = two.x;
SELECT a FROM (SELECT 1, 2) s (a, a);
SELECT * FROM (SELECT 1, 'x') s (a, b, c);
SELECT * FROM city c (a, b, c);
SELECT * FROM generate_series(1, 2) g (n, m);
SELECT * FROM (SELECT 1, 'x') AS (a, b);
SELECT * FROM (SELECT 1, 'x') (a, b);
SELECT * FROM city c ();
SELECT * FROM city c (a int);
UPDATE city AS c (a, b) SET id = 1;

-- A query in FROM needs no alias. Then only its columns have names.
SELECT * FROM (SELECT 1 AS a);
SELECT a, b FROM (SELECT 1 AS a), (SELECT 2 AS b);
SELECT name, word FROM city JOIN (VALUES (1, 'one'), (3, 'three')) ON column1 = id JOIN (SELECT 'one' AS word) ON word = column2;
SELECT a FROM (SELECT 1 AS a), (SELECT 2 AS a);
SELECT unnamed_subquery.a FROM (SELECT 1 AS a);
SELECT a, count(*) FROM (SELECT 1 AS a, 2 AS b) GROUP BY b;
SELECT * FROM (SELECT 1 AS a) WHERE c = 1;

-- Another pair of parentheses changes nothing, and clauses can stand between two of them.
SELECT * FROM ((SELECT 1 AS a));
SELECT * FROM (((SELECT 1 AS a))) AS x (b);
SELECT * FROM ((SELECT id FROM city) ORDER BY id DESC LIMIT 2) ORDER BY id;
SELECT * FROM ((SELECT id FROM city) EXCEPT (VALUES (1), (2)));
((SELECT id FROM city ORDER BY id LIMIT 2) UNION ALL (VALUES (9))) ORDER BY id DESC;
SELECT ((SELECT id FROM city ORDER BY id) LIMIT 1) + 1, 3 IN ((SELECT id FROM city) OFFSET 3);
