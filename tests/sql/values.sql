-- VALUES is a query of its own. Its columns are called column1, column2 and so on.
VALUES (1, 'a'), (2, 'b');
VALUES (1, 'a'), (2, NULL) ORDER BY 1 DESC LIMIT 1;
VALUES (1, 'a'), (2, 'b') ORDER BY column2 DESC OFFSET 1;
VALUES (1), (2), (3) ORDER BY -column1 FETCH FIRST 2 ROWS ONLY;
VALUES (1 + 1, current_date > '2026-01-01', upper('x') || 'y');
(VALUES (1), (2)) ORDER BY 1 DESC;

-- Each column has one type that has room for all of its values.
SELECT pg_typeof(column1), column1 FROM (VALUES (1), (2::bigint), (NULL)) AS x;
SELECT pg_typeof(column1), pg_typeof(column2) FROM (VALUES (NULL, 'a'::varchar(3)), (NULL, 'b'::varchar(4))) AS x;
VALUES (1), (2.5::float8), ('3');
VALUES (1), ('x');
VALUES ('x'), (1);
VALUES (1), (2), ('x'::text);
VALUES (1), (2, 3);
VALUES (1, 2), (3);
VALUES (DEFAULT);
VALUES ();
VALUES (1), (2) WHERE true;
VALUES (count(*));
VALUES (a);
VALUES (1), (2) LIMIT column1;
VALUES (1, 2), (3, 4) ORDER BY 3;

-- It can stand wherever a query can.
SELECT * FROM (VALUES (1, 'a'), (2, 'b')) AS x WHERE column1 > 1;
SELECT x.column2, count(*) FROM (VALUES (1, 'a'), (2, 'b'), (3, 'a')) AS x GROUP BY column2 ORDER BY 1;
SELECT * FROM (VALUES (1), (2)) AS x JOIN (VALUES (2, 'two'), (3, 'three')) AS y ON x.column1 = y.column1;
SELECT 1 IN (VALUES (1), (2)), 3 NOT IN (VALUES (1), (2)), EXISTS (VALUES (1)), EXISTS (VALUES (1) LIMIT 0);
SELECT (VALUES (1)), (VALUES (2)) + 1, (VALUES ('x'))::varchar(2);
SELECT (VALUES (1), (2));
VALUES ((SELECT 1), (VALUES ('x')));
VALUES (1), (2) UNION SELECT 3 ORDER BY 1;
SELECT 1 AS n UNION ALL VALUES (1), (2) ORDER BY n;
VALUES (1), (2) EXCEPT VALUES (1);
VALUES ($1, 1), (2, $2) \bind 2 1 \g
VALUES ($1::int), ($2) ORDER BY 1 \bind 2 1 \g

-- What a subquery gives has the name of its column, whatever kind of query it is.
SELECT (SELECT 1 AS a UNION SELECT 1), (SELECT * FROM (SELECT 1 AS b) AS x), (SELECT c.* FROM (SELECT 1 AS c) AS c);

-- In an INSERT, VALUES can have a DEFAULT, and a literal gets the type of its column. With anything behind it, it is a
-- query, and that settles the types.
CREATE TABLE t (a int DEFAULT 7, b text DEFAULT 'd', c date);
INSERT INTO t (VALUES (1, 'a', '2026-01-01'), (DEFAULT, 'b', '2026-01-02')) RETURNING *;
INSERT INTO t VALUES (3, 'x'), (4, 'y') ORDER BY 1 DESC LIMIT 1 RETURNING *;
INSERT INTO t VALUES (5, 'z') UNION SELECT 5, 'z' RETURNING *;
INSERT INTO t (a) (VALUES (6), ('7')) ORDER BY 1 RETURNING a;
INSERT INTO t SELECT column2, column1 FROM (VALUES ('p', 8), ('q', 9)) AS x RETURNING a, b;
INSERT INTO t VALUES (1, 'a', '2026-01-01') LIMIT 1;
INSERT INTO t VALUES (1, 'a'), (DEFAULT, 'c') LIMIT 1;
INSERT INTO t VALUES (1, 'a', NULL, 4) LIMIT 1;
INSERT INTO t (a, b) VALUES (1) LIMIT 1;
INSERT INTO t VALUES (1, 'a') WHERE true;
