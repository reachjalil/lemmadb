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
