-- UNION puts the rows of queries together, and takes equal ones out unless it has ALL.
CREATE TABLE member (id int PRIMARY KEY, name text, born date);
CREATE TABLE guest (id bigint PRIMARY KEY, name varchar(20), seen timestamp);
INSERT INTO member VALUES (1, 'Ada', '1990-05-01'), (2, 'Bo', NULL), (3, 'Cy', '2001-12-31');
INSERT INTO guest VALUES (2, 'Bo', NULL), (3, 'Dee', '2026-12-22 10:30:00'), (4000000000, 'Cy', '2001-12-31');
SELECT name FROM member UNION SELECT name FROM guest ORDER BY name;
SELECT name FROM member UNION ALL SELECT name FROM guest ORDER BY name;
SELECT id, name FROM member UNION DISTINCT SELECT id, name FROM guest ORDER BY id, name;
SELECT 1 AS n UNION ALL SELECT 1 UNION SELECT 1 UNION ALL SELECT 1;
SELECT 1 AS n UNION ALL (SELECT 1 UNION SELECT 1);
SELECT 1 AS n UNION SELECT 1 UNION ALL (SELECT 2 UNION ALL SELECT 2) ORDER BY n;
SELECT NULL AS n UNION SELECT NULL;

-- Its columns have the names of the first query, and types that have room for all.
SELECT id AS number, born AS day FROM member UNION ALL SELECT id, seen FROM guest ORDER BY number, day;
SELECT pg_typeof(id), pg_typeof(name), pg_typeof(day) FROM (
    SELECT id, name, born AS day FROM member UNION ALL SELECT id, name, seen FROM guest) AS mixed WHERE id = 1;
SELECT pg_typeof(name) FROM (SELECT name FROM guest UNION ALL SELECT 'x') AS few WHERE name = 'x';
SELECT 1::smallint AS n UNION ALL SELECT 2.5::float8 UNION ALL SELECT 3 ORDER BY n;
SELECT id FROM member UNION SELECT name FROM guest;
SELECT id FROM member UNION SELECT born FROM member;
SELECT id, name FROM member UNION SELECT id FROM guest;

-- A text without a type gets the one of the column beside it. Two of them are texts from then on.
SELECT born FROM member UNION SELECT '2026-01-01' ORDER BY 1;
SELECT '7' AS n UNION SELECT id FROM member ORDER BY n;
SELECT id FROM member UNION SELECT 'seven';
SELECT NULL UNION SELECT NULL UNION SELECT 1;
SELECT '1.5' UNION SELECT 2 UNION SELECT 2.5::float8;

-- An order and limits behind the last query are for the whole. In parentheses, a query has its own.
SELECT name FROM member UNION SELECT name FROM guest ORDER BY 1 DESC LIMIT 2;
SELECT name FROM member UNION SELECT name FROM guest ORDER BY name OFFSET 1 LIMIT 2;
(SELECT id, name FROM member ORDER BY id DESC LIMIT 1) UNION ALL (SELECT id, name FROM guest ORDER BY id LIMIT 1) ORDER BY id;
SELECT id AS n FROM member UNION SELECT id FROM guest ORDER BY n + 1;
SELECT id AS n FROM member UNION SELECT id FROM guest ORDER BY m;
SELECT id AS n FROM member UNION SELECT id FROM guest ORDER BY member.id;
SELECT id AS n FROM member UNION SELECT id FROM guest LIMIT n;
SELECT name FROM member ORDER BY name UNION SELECT name FROM guest;

-- Parentheses around a query change nothing, and what stands behind them is added to it.
((SELECT name FROM member WHERE id > 1)) ORDER BY name DESC LIMIT 1;
(SELECT name FROM member ORDER BY name LIMIT 2) OFFSET 1;
(SELECT 1 ORDER BY 1) ORDER BY 1;
(SELECT 1 LIMIT 1) LIMIT 1;
(SELECT 1 OFFSET 0) OFFSET 0;

-- It can stand wherever a query can.
SELECT count(*), count(DISTINCT name) FROM (SELECT name FROM member UNION ALL SELECT name FROM guest) AS everybody;
SELECT m.name, c.what FROM member AS m
    JOIN (SELECT id, 'member' AS what FROM member UNION ALL SELECT id, 'guest' FROM guest) AS c ON c.id = m.id ORDER BY 1, 2;
SELECT a FROM ((SELECT 1 AS a) UNION SELECT 2) AS x ORDER BY a;
SELECT name FROM member WHERE id IN (SELECT 1 UNION SELECT id FROM guest) ORDER BY name;
SELECT 2 IN ((SELECT 1) UNION SELECT 2), EXISTS ((SELECT 1 WHERE false) UNION ALL SELECT 2 WHERE false);
SELECT ((SELECT max(id) FROM member) UNION SELECT 3) + 1, (SELECT 1 UNION SELECT 1);
SELECT (SELECT 1 UNION SELECT 2);
INSERT INTO member (id, name) SELECT 10, 'x' UNION ALL SELECT id::int + 10, name FROM guest WHERE id < 9;
SELECT id, name FROM member WHERE id >= 10 ORDER BY id;
INSERT INTO member (id) SELECT '20' UNION SELECT '21';
SELECT max(n), count(*) FROM (SELECT count(*) AS n FROM member UNION ALL SELECT count(*) FROM guest) AS counts;

-- INTERSECT gives the rows that both queries have, and EXCEPT those of the first one that the second one doesn't have.
SELECT name FROM member INTERSECT SELECT name FROM guest ORDER BY name;
SELECT name FROM member EXCEPT SELECT name FROM guest ORDER BY name;
SELECT name FROM guest EXCEPT DISTINCT SELECT name FROM member;
SELECT id, name FROM member INTERSECT DISTINCT SELECT id, name FROM guest;
SELECT NULL INTERSECT SELECT NULL;
SELECT 1, NULL EXCEPT SELECT 1, NULL;

-- With ALL, each row of one query stands for one row of the other.
CREATE TABLE few (n int, name text);
CREATE TABLE more (n int, name text);
INSERT INTO few VALUES (1, 'a'), (1, 'a'), (2, NULL), (4, 'd');
INSERT INTO more VALUES (1, 'a'), (1, 'a'), (1, 'a'), (2, NULL), (2, NULL), (3, 'c');
SELECT * FROM more INTERSECT ALL SELECT * FROM few ORDER BY n;
SELECT * FROM more INTERSECT SELECT * FROM few ORDER BY n;
SELECT * FROM more EXCEPT ALL SELECT * FROM few ORDER BY n;
SELECT * FROM more EXCEPT SELECT * FROM few ORDER BY n;
SELECT n FROM more EXCEPT ALL SELECT n FROM few EXCEPT ALL SELECT 2 ORDER BY n;
SELECT n FROM more EXCEPT ALL SELECT n FROM few EXCEPT SELECT 2 ORDER BY n;
SELECT n FROM more INTERSECT ALL SELECT n FROM more INTERSECT ALL SELECT n FROM few ORDER BY n;
SELECT n FROM more INTERSECT ALL SELECT n FROM few INTERSECT SELECT n FROM few ORDER BY n;
SELECT n FROM more INTERSECT SELECT n FROM few INTERSECT ALL SELECT n FROM few ORDER BY n;

-- INTERSECT binds more tightly than UNION and EXCEPT, which go from left to right.
SELECT 1 AS n UNION SELECT 2 INTERSECT SELECT 3;
(SELECT 1 AS n UNION SELECT 2) INTERSECT SELECT 3;
SELECT 1 AS n INTERSECT SELECT 1 UNION ALL SELECT 2 INTERSECT ALL SELECT 2 ORDER BY n;
SELECT 1 AS n EXCEPT SELECT 1 UNION SELECT 1;
SELECT 1 AS n EXCEPT (SELECT 1 UNION SELECT 1);
SELECT n FROM more EXCEPT SELECT 1 EXCEPT SELECT 2;
SELECT n FROM more EXCEPT (SELECT 1 EXCEPT SELECT 1) ORDER BY n;
SELECT n FROM more EXCEPT SELECT n FROM few INTERSECT SELECT 1 ORDER BY n DESC LIMIT 1;
-- If the first query has no rows, nobody asks for the others. So these are no errors.
SELECT n FROM few WHERE n < 0 INTERSECT SELECT 1 / (n - 1) FROM more;
SELECT n FROM few WHERE n < 0 EXCEPT ALL SELECT 1 / (n - 1) FROM more;
SELECT 1 / (n - 1) FROM more EXCEPT SELECT n FROM few WHERE n < 0;

-- Types and names are settled as for UNION.
SELECT id AS number, born FROM member INTERSECT SELECT id, seen FROM guest;
SELECT pg_typeof(n), n FROM (SELECT 2::smallint AS n INTERSECT SELECT id FROM guest) AS x;
SELECT '7' AS n INTERSECT SELECT 7;
SELECT '1' AS n UNION SELECT '2' INTERSECT SELECT 3;
SELECT '1' EXCEPT SELECT '2' EXCEPT SELECT 3;
SELECT 1 INTERSECT SELECT 'x';
SELECT 1 EXCEPT SELECT 'x'::text;
SELECT 1, 2 INTERSECT SELECT 1;
SELECT 1, 2 UNION SELECT 1 INTERSECT SELECT 1;
SELECT 1, 2 EXCEPT ALL SELECT 1;
SELECT n FROM few EXCEPT SELECT n FROM more ORDER BY n + 1;
SELECT name FROM member WHERE id IN (SELECT id FROM guest EXCEPT SELECT 3) ORDER BY name;
INSERT INTO few SELECT n + 10, name FROM more EXCEPT ALL SELECT 11, 'a' ORDER BY 1 RETURNING n, name;
