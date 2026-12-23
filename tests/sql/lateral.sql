-- LATERAL: a query in FROM that uses the columns of what stands before it, and functions, which can without the word
CREATE TABLE author (id int PRIMARY KEY, name text, born int);
CREATE TABLE book (id int PRIMARY KEY, author int, title varchar(20), year int);
CREATE INDEX ON book (author, year);
CREATE TABLE sale (book bigint, day date, copies int);
INSERT INTO author VALUES (1, 'Ada', 1815), (2, 'Bo', 1900), (3, 'Cy', NULL), (4, 'Di', 1950);
INSERT INTO book VALUES (10, 1, 'Notes', 1843), (11, 1, 'Letters', 1850), (12, 1, 'More letters', 1851),
    (20, 2, 'Trees', 1930), (21, 2, 'Roots', 1930), (30, NULL, 'Nobody''s', 2000), (40, 4, 'Late', NULL);
INSERT INTO sale VALUES (10, '2026-01-01', 5), (10, '2026-01-02', 7), (11, '2026-01-01', 1), (20, '2026-01-01', 9),
    (21, '2026-01-02', NULL), (NULL, '2026-01-03', 3);

-- The first ones of each group
SELECT a.name, b.title FROM author a, LATERAL (SELECT title FROM book WHERE author = a.id ORDER BY year DESC, id LIMIT 2) AS b
    ORDER BY 1, 2;
SELECT a.name, b.* FROM author a LEFT JOIN LATERAL (SELECT title, year FROM book b WHERE b.author = a.id ORDER BY year, id LIMIT 1)
    AS b ON true ORDER BY a.id;
SELECT a.name, b.n, b.last FROM author a CROSS JOIN LATERAL (SELECT count(*) AS n, max(year) AS last FROM book WHERE author = a.id) b
    ORDER BY a.id;
SELECT a.name, b.title FROM author a JOIN LATERAL (SELECT * FROM book WHERE author = a.id) AS b ON b.year > a.born + 30 ORDER BY 1, 2;
SELECT a.name, b.title FROM author a LEFT JOIN LATERAL (SELECT * FROM book WHERE author = a.id) AS b ON b.year > a.born + 30 ORDER BY 1, 2;
SELECT a.name, b.title FROM author a LEFT JOIN LATERAL (SELECT * FROM book WHERE author = a.id) AS b ON a.id = 2 ORDER BY 1, 2;
SELECT a.name, b.title FROM author a LEFT JOIN LATERAL (SELECT * FROM book WHERE author = a.id) AS b ON true WHERE b.id IS NULL;
SELECT a.name, b.title FROM author a LEFT JOIN LATERAL (SELECT * FROM book WHERE author = a.id) AS b ON false ORDER BY 1;

-- One after the other, and in each other
SELECT a.name, b.title, s.copies FROM author a, LATERAL (SELECT * FROM book WHERE author = a.id) AS b,
    LATERAL (SELECT sum(copies) AS copies FROM sale WHERE book = b.id AND a.born < 1900) AS s ORDER BY 1, 2;
SELECT a.id, x.n, y.n FROM author a, LATERAL (SELECT a.id + 1 AS n) AS x JOIN LATERAL (SELECT x.n * a.id AS n) AS y ON true ORDER BY 1;
SELECT a.name, b.title, b.first FROM author a, LATERAL (SELECT title, s.first FROM book, LATERAL
    (SELECT min(day) AS first FROM sale WHERE book = book.id AND copies > a.id) AS s WHERE author = a.id) AS b ORDER BY 1, 2;
SELECT a.name, (SELECT sum(s.copies) FROM book b, LATERAL (SELECT copies FROM sale WHERE book = b.id AND a.id < 2) AS s
    WHERE b.author = a.id) FROM author a ORDER BY 1;
SELECT a.name FROM author a WHERE EXISTS (SELECT 1 FROM book b, LATERAL (SELECT copies FROM sale WHERE book = b.id) AS s
    WHERE b.author = a.id AND s.copies > 5) ORDER BY 1;
SELECT a.name, (SELECT x.n FROM (SELECT a.id * 10 AS n) AS x) FROM author a ORDER BY 1;
SELECT a.name, (SELECT max(x.n) FROM book b, (SELECT a.id * 10 AS n) AS x WHERE b.id > x.n) FROM author a ORDER BY 1;

-- Other queries than a SELECT
SELECT a.id, x.* FROM author a, LATERAL (VALUES (a.id, a.born), (a.born, a.id)) AS x (p, q) ORDER BY 1, 2, 3;
SELECT a.id, x.* FROM author a, LATERAL (SELECT a.id UNION SELECT a.born EXCEPT SELECT 1900) AS x (p) ORDER BY 1, 2;
SELECT a.id, x.* FROM author a, LATERAL ((SELECT a.id)) AS x (p) ORDER BY 1;
SELECT a.id, x.n FROM author a, LATERAL (SELECT DISTINCT year > 1900 AS n FROM book WHERE author <= a.id) AS x ORDER BY 1, 2;
SELECT a.id, x.title FROM author a, LATERAL (SELECT title FROM book ORDER BY id LIMIT a.id - 1 OFFSET a.id) AS x ORDER BY 1, 2;
SELECT a.id, x.year, x.n FROM author a, LATERAL (SELECT year, count(*) + a.id AS n FROM book WHERE author = a.id GROUP BY year
    HAVING count(*) < a.id) AS x ORDER BY 1, 2;
SELECT a.id, x FROM author a, LATERAL (SELECT 1 WHERE a.id > 2) AS x (x) ORDER BY 1;

-- Functions
SELECT a.id, n FROM author a, generate_series(1, a.id) AS n ORDER BY 1, 2;
SELECT a.id, n FROM author a CROSS JOIN LATERAL generate_series(a.id, 4, 2) AS n ORDER BY 1, 2;
SELECT a.id, n FROM author a LEFT JOIN generate_series(3, a.id) AS g (n) ON true ORDER BY 1, 2;
SELECT a.id, n FROM author a JOIN generate_series(1, a.id) AS n ON n * 2 > a.id ORDER BY 1, 2;
SELECT a.id, g.n, h FROM author a, generate_series(1, a.id) AS g (n), generate_series(g.n, a.id - 1) AS h ORDER BY 1, 2, 3;
SELECT a.id, (SELECT sum(n) FROM generate_series(1, a.id) AS n) FROM author a ORDER BY 1;
SELECT a.id, count(n) FROM author a LEFT JOIN generate_series(a.born, 1901) AS n ON true GROUP BY a.id ORDER BY 1;
SELECT n, m FROM generate_series(1, (SELECT max(id) FROM author)) AS n, generate_series(1, (SELECT count(*) FROM book WHERE author = n)) AS m
    ORDER BY 1, 2;

-- With other joins around
SELECT a.name, x.title, x.copies FROM author a LEFT JOIN (book b JOIN LATERAL (SELECT copies FROM sale WHERE book = b.id) AS s ON true)
    AS x ON x.author = a.id ORDER BY 1, 2, 3;
SELECT a.name, b.title, s.copies FROM author a LEFT JOIN (book b JOIN LATERAL (SELECT copies FROM sale WHERE book = b.id AND copies > a.id) s
    ON true) ON b.author = a.id ORDER BY 1, 2, 3;
SELECT a.name, b.title, s.n FROM author a, book b FULL JOIN LATERAL (SELECT a.id * 10 AS n) AS s ON s.n = b.id WHERE a.id < 3 ORDER BY 1, 2, 3;
SELECT a.name, b.title, s.n FROM author a, book b RIGHT JOIN LATERAL (SELECT a.id * 10 AS n) AS s ON s.n = b.id ORDER BY 1, 2, 3;
SELECT x.id, s.copies, x.name FROM (author a JOIN LATERAL (SELECT id AS one FROM book WHERE author = a.id) AS b ON true) AS x
    RIGHT JOIN sale s ON s.book = x.one ORDER BY 1, 2, 3;
SELECT id, s.n FROM author JOIN (SELECT id, year FROM book) AS b USING (id), LATERAL (SELECT id AS n) AS s;
SELECT id, s.n FROM author LEFT JOIN (SELECT id - 9 AS id FROM book) AS b USING (id), LATERAL (SELECT id * 2 AS n) AS s ORDER BY 1;
SELECT * FROM (SELECT 1 AS p) AS one NATURAL JOIN LATERAL (SELECT one.p, 2 AS q) AS two;
SELECT * FROM (SELECT 1 AS p) AS one JOIN LATERAL (SELECT one.p, 2 AS q) AS two USING (p);

-- With the rest of SQL
WITH top AS (SELECT a.id, b.year FROM author a, LATERAL (SELECT year FROM book WHERE author = a.id ORDER BY 1 LIMIT 1) AS b)
    SELECT t.id, n FROM top t, LATERAL (SELECT count(*) AS n FROM top WHERE year <= t.year) AS c ORDER BY 1;
WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT x.n FROM r, LATERAL (SELECT r.n * 2 AS n WHERE r.n < 20) AS x) SELECT * FROM r;
WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT x.n FROM r, generate_series(r.n + 1, 3) AS x (n)) SELECT n, count(*) FROM r GROUP BY n ORDER BY 1;
PREPARE best (int, text) AS SELECT a.name || $2, b.title FROM author a, LATERAL (SELECT title FROM book WHERE author = a.id AND year < $1
    ORDER BY year DESC, id LIMIT 1) AS b ORDER BY 1;
EXECUTE best (1851, '!');
EXECUTE best (2000, '');
CREATE TABLE best AS SELECT a.id, b.title FROM author a LEFT JOIN LATERAL (SELECT title FROM book WHERE author = a.id ORDER BY id LIMIT 1) b ON true;
INSERT INTO best SELECT b.id + 10, x.title FROM best b, LATERAL (SELECT title FROM best WHERE id > b.id ORDER BY id LIMIT 1) AS x;
UPDATE best SET title = (SELECT x.t FROM (SELECT 1) AS one, LATERAL (SELECT upper(best.title) AS t) AS x) WHERE id < 3 RETURNING *;
SELECT * FROM best ORDER BY id;
SELECT count(DISTINCT x.r) FROM author a, LATERAL (SELECT random() AS r WHERE a.id > 0) AS x;

-- What can't be used
SELECT 1 FROM author a, (SELECT title FROM book WHERE author = a.id) AS b;
SELECT 1 FROM author a JOIN (SELECT title FROM book WHERE author = born) AS b ON true;
SELECT 1 FROM author a, (VALUES (a.id)) AS b;
SELECT 1 FROM author a, (SELECT 1 FROM book b JOIN sale s ON s.book = b.id AND b.author = a.id) AS b;
SELECT 1 FROM author a, (SELECT 1 UNION SELECT a.id) AS b;
SELECT 1 FROM LATERAL (SELECT title FROM book WHERE author = a.id) AS b, author a;
SELECT 1 FROM generate_series(1, a.id) AS b, author a;
SELECT 1 FROM author a RIGHT JOIN LATERAL (SELECT title FROM book WHERE author = a.id) AS b ON true;
SELECT 1 FROM author a FULL JOIN LATERAL (SELECT title FROM book WHERE author = born) AS b ON true;
SELECT 1 FROM author a RIGHT JOIN generate_series(1, a.id) AS b ON true;
SELECT 1 FROM author a RIGHT JOIN (book b JOIN LATERAL (SELECT a.id) AS c ON true) ON true;
SELECT 1 FROM (author a JOIN book b ON true) AS x, LATERAL (SELECT a.id) AS y;
SELECT 1 FROM author a, LATERAL (SELECT a.nosuch) AS b;
SELECT 1 FROM author a, book b, LATERAL (SELECT id) AS c;
SELECT 1 FROM author a, LATERAL (SELECT 1) AS a;
SELECT 1 FROM author a, LATERAL (book b JOIN sale s ON true) AS c;
SELECT 1 FROM author a, LATERAL book AS b;
SELECT 1 FROM author a, LATERAL (SELECT title FROM book WHERE author = a.name) AS b;
SELECT 1 FROM author a, generate_series(1, a.name) AS b;
SELECT 1 FROM author a, generate_series(1, count(*)) AS b;
SELECT 1 FROM author a JOIN generate_series(0, a.id / 0) AS b ON true;
SELECT 1 FROM author a, generate_series(1, 5, a.id - 1) AS b;
