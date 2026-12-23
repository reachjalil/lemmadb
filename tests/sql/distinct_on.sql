-- DISTINCT ON keeps the first row of each group in the order of ORDER BY.
CREATE TABLE visit (id int PRIMARY KEY, city text, day date, people int, cost numeric, code char(3));
INSERT INTO visit VALUES (1, 'Rome', '2026-01-03', 4, 1.0, 'a'), (2, 'Oslo', '2026-01-01', 9, 1.00, 'a  '), (3, 'Rome', '2026-01-01', 4, 2.5, 'b'),
    (4, 'Oslo', '2026-01-05', 1, NULL, NULL), (5, NULL, '2026-01-02', 7, 2.50, 'b'), (6, 'Bern', NULL, NULL, 1, 'c'),
    (7, 'Rome', NULL, 2, NULL, 'a'), (8, NULL, '2026-01-02', 7, 0, NULL), (9, 'Bern', '2026-01-09', 3, 0.0, 'c');

SELECT DISTINCT ON (city) * FROM visit ORDER BY city, id;
SELECT DISTINCT ON (city) * FROM visit ORDER BY city, id DESC;
SELECT DISTINCT ON (city) city, day, id FROM visit ORDER BY city DESC, day DESC NULLS LAST, id;
SELECT DISTINCT ON (city) city, day, id FROM visit ORDER BY city NULLS FIRST, day, id;
SELECT DISTINCT ON (city) city FROM visit;
SELECT DISTINCT ON (city) city FROM visit ORDER BY city DESC NULLS LAST;
SELECT DISTINCT ON (city) people FROM visit ORDER BY city, people;
SELECT DISTINCT ON (city, people) city, people, id FROM visit ORDER BY city, people, id;
SELECT DISTINCT ON (people, city) city, people, id FROM visit ORDER BY city, people, id;
SELECT DISTINCT ON (people, city) city, people, count(*) FROM visit GROUP BY city, people ORDER BY city;
SELECT DISTINCT ON (city, city) city, id FROM visit ORDER BY city, id;
SELECT DISTINCT ON (city) city, id FROM visit ORDER BY city, city DESC, id;

-- By a place, by the name of an item and by an expression
SELECT DISTINCT ON (1) city, id FROM visit ORDER BY 1, 2;
SELECT DISTINCT ON (2) id, city FROM visit ORDER BY 2, 1;
SELECT DISTINCT ON (town) city AS town, id FROM visit ORDER BY town, id;
SELECT DISTINCT ON (city) city AS town, id FROM visit ORDER BY town, id;
SELECT DISTINCT ON (id) people AS id, city FROM visit ORDER BY id, city;
SELECT DISTINCT ON (visit.id) people AS id, city FROM visit ORDER BY visit.id, city LIMIT 3;
SELECT DISTINCT ON (upper(city)) id FROM visit ORDER BY upper(city), id;
SELECT DISTINCT ON (upper(city)) id, upper(city) FROM visit ORDER BY 2, 1;
SELECT DISTINCT ON (id % 3) id FROM visit ORDER BY id % 3, id;
SELECT DISTINCT ON (id % 3, id % 2) id FROM visit ORDER BY id % 3, id % 2 DESC, id DESC;
SELECT DISTINCT ON (people > 3) people > 3 AS many, id FROM visit ORDER BY people > 3, id;
SELECT DISTINCT ON (NULL::int) id FROM visit ORDER BY NULL::int, id;

-- What is equal counts as one, however it is written.
SELECT DISTINCT ON (cost) cost, id FROM visit ORDER BY cost, id;
SELECT DISTINCT ON (cost) cost, id FROM visit ORDER BY cost DESC NULLS LAST, id DESC;
SELECT DISTINCT ON (code) code, id FROM visit ORDER BY code, id;
SELECT DISTINCT ON (code, cost) code, cost, id FROM visit ORDER BY code, cost, id;
SELECT DISTINCT ON (x) x, y FROM (VALUES ('0'::float8, 1), (0.0, 2), ('NaN', 3), ('NaN', 4)) AS v (x, y) ORDER BY x, y;

-- LIMIT counts the rows that stay.
SELECT DISTINCT ON (city) city, id FROM visit ORDER BY city, id LIMIT 2;
SELECT DISTINCT ON (city) city, id FROM visit ORDER BY city, id LIMIT 2 OFFSET 1;
SELECT DISTINCT ON (city) city, id FROM visit ORDER BY city, id OFFSET 3;
SELECT DISTINCT ON (city) city, id FROM visit ORDER BY city, id LIMIT 0;
SELECT DISTINCT ON (city) city FROM visit ORDER BY city LIMIT 3;
SELECT DISTINCT ON (id) id FROM visit ORDER BY id DESC LIMIT 2 OFFSET 1;
SELECT DISTINCT ON (city) city, id FROM visit WHERE people > 3 ORDER BY city, id;
SELECT DISTINCT ON (city) city, id FROM visit WHERE false ORDER BY city, id;

-- With groups, and inside of other queries
SELECT DISTINCT ON (count(*)) count(*), city FROM visit GROUP BY city ORDER BY count(*), city;
SELECT DISTINCT ON (max(people) > 5) city, max(people) FROM visit GROUP BY city HAVING count(*) > 1 ORDER BY max(people) > 5, city;
SELECT * FROM (SELECT DISTINCT ON (city) * FROM visit ORDER BY city, day DESC NULLS LAST, id) AS last ORDER BY id;
SELECT v.id, last.id FROM visit v JOIN (SELECT DISTINCT ON (city) city, id FROM visit ORDER BY city, id DESC) last USING (city) ORDER BY 1;
SELECT city FROM visit v WHERE id IN (SELECT DISTINCT ON (people) id FROM visit WHERE city = v.city ORDER BY people, id) ORDER BY id;
SELECT (SELECT DISTINCT ON (city) id FROM visit WHERE city = v.city ORDER BY city, id DESC) FROM visit v ORDER BY v.id;
SELECT EXISTS (SELECT DISTINCT ON (city) id FROM visit ORDER BY city), EXISTS (SELECT DISTINCT ON (city) id FROM visit ORDER BY city OFFSET 3),
    EXISTS (SELECT DISTINCT ON (city) id FROM visit ORDER BY city OFFSET 4), EXISTS (SELECT DISTINCT ON (city) id FROM visit LIMIT 0);
SELECT a.n, x.* FROM generate_series(1, 2) AS a (n), LATERAL (SELECT DISTINCT ON (city) city, id FROM visit WHERE id > a.n * 2 ORDER BY city, id) AS x
    ORDER BY 1, 2;
(SELECT DISTINCT ON (city) id FROM visit ORDER BY city, id) UNION (SELECT DISTINCT ON (people) id FROM visit ORDER BY people, id) ORDER BY 1;
WITH last AS (SELECT DISTINCT ON (city) city, id FROM visit ORDER BY city, id DESC) SELECT count(*), max(id) FROM last;
SELECT DISTINCT ON (v.city) v.city, w.id FROM visit v JOIN visit w ON w.id = v.id + 1 ORDER BY v.city, w.id DESC;
SELECT DISTINCT ON (n) n, m FROM generate_series(1, 3) AS n, generate_series(n, 4) AS m ORDER BY n, m DESC;
CREATE TABLE last AS SELECT DISTINCT ON (city) id, city FROM visit ORDER BY city, id DESC;
INSERT INTO last SELECT DISTINCT ON (people) id + 10, '7' FROM visit WHERE people IS NOT NULL ORDER BY people, id;
SELECT * FROM last ORDER BY id;
PREPARE first (int) AS SELECT DISTINCT ON (id % $1) id FROM visit WHERE id > $2 ORDER BY id % $1, id;
EXECUTE first (4, 2);

-- What is wrong
SELECT DISTINCT ON (city) city, id FROM visit ORDER BY id;
SELECT DISTINCT ON (city) city, id FROM visit ORDER BY id, city;
SELECT DISTINCT ON (city, people) city, id FROM visit ORDER BY city, id;
SELECT DISTINCT ON (city, people) city, id FROM visit ORDER BY city, id, people;
SELECT DISTINCT ON (id % 2, city || 'a') city, id FROM visit ORDER BY city, id;
SELECT DISTINCT ON (3) city, id FROM visit;
SELECT DISTINCT ON (0) city, id FROM visit;
SELECT DISTINCT ON ('city') city, id FROM visit;
SELECT DISTINCT ON (nosuch) city, id FROM visit;
SELECT DISTINCT ON (id) city AS id, people AS id FROM visit;
SELECT DISTINCT ON (people) city FROM visit GROUP BY city;
SELECT DISTINCT ON (count(*)) id FROM visit;
SELECT DISTINCT ON () id FROM visit;
SELECT DISTINCT ON id FROM visit;
SELECT DISTINCT ON (id) FROM visit;
SELECT DISTINCT ON (id, ) id FROM visit;
SELECT ALL DISTINCT id FROM visit;
SELECT DISTINCT city FROM visit ORDER BY id;
SELECT DISTINCT city FROM visit ORDER BY city NULLS FIRST, city IS NULL;
