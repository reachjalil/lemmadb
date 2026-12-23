-- Aggregates, GROUP BY, HAVING and DISTINCT.

CREATE TABLE sale (id int PRIMARY KEY, shop text, item text, amount int, weight double precision);
INSERT INTO sale VALUES
  (1, 'north', 'nut', 5, 0.5), (2, 'north', 'bolt', 3, 1.5), (3, 'south', 'nut', 2, 0.25), (4, 'south', 'nut', NULL, NULL),
  (5, NULL, 'gear', 7, 10), (6, NULL, 'nut', 1, NULL), (7, 'east', 'gear', NULL, NULL);

SELECT count(*), count(amount), count(shop), sum(amount), min(amount), max(amount) FROM sale;
SELECT min(shop), max(item), sum(weight), avg(weight), min(weight) FROM sale;

-- Over no rows, count is 0 and the others are NULL. With GROUP BY there is no group, and so no row.
SELECT count(*), count(amount), sum(amount), min(shop), avg(weight) FROM sale WHERE id > 100;
SELECT shop, count(*) FROM sale WHERE id > 100 GROUP BY shop;
SELECT count(*), sum(amount) FROM sale WHERE shop = 'east';

-- One row for each group. The NULLs are a group too.
SELECT shop, count(*), count(amount), sum(amount) FROM sale GROUP BY shop ORDER BY shop;
SELECT shop, item, sum(amount) FROM sale GROUP BY shop, item ORDER BY shop, item;
SELECT item, sum(amount) * 2 + 1 AS more, max(amount) - min(amount) AS span FROM sale GROUP BY item ORDER BY more;

-- Groups by an expression, by the place in the select list, and by the name there.
SELECT amount > 2 AS many, count(*) FROM sale GROUP BY amount > 2 ORDER BY many;
SELECT upper(shop), count(*) FROM sale GROUP BY 1 ORDER BY 1;
SELECT length(item) AS size, count(*) FROM sale GROUP BY size ORDER BY size;
SELECT count(*) FROM sale GROUP BY shop ORDER BY count(*) DESC, shop;

-- HAVING keeps groups as WHERE keeps rows.
SELECT shop, sum(amount) FROM sale GROUP BY shop HAVING sum(amount) > 2 ORDER BY shop;
SELECT shop FROM sale GROUP BY shop HAVING count(amount) = 0;
SELECT count(*) FROM sale HAVING count(*) > 100;
SELECT 1 AS one FROM sale HAVING count(*) > 1;

-- A sum of bigints is a numeric, and stays one.
CREATE TABLE part (id int PRIMARY KEY, size bigint);
INSERT INTO part VALUES (1, 7), (2, 5000000000), (3, NULL), (4, 8);
SELECT sum(size), pg_typeof(sum(size)), pg_typeof(sum(id)) FROM part;
SELECT sum(size) + 1, sum(size) - 0.5::float8, sum(size) % 7, -sum(size), abs(-sum(size)), sum(size)::bigint / 2 FROM part;
SELECT coalesce(sum(size), 0), greatest(sum(size), 1), sum(size)::text || '!', sum(size)::float8 FROM part;
SELECT sum(n), max(n), count(n) FROM (SELECT sum(size) AS n FROM part GROUP BY id) AS each;
SELECT id FROM part WHERE size IN (SELECT sum(size) FROM part GROUP BY id) ORDER BY id;
SELECT id, sum(size) AS sum FROM part GROUP BY id HAVING sum(size) > 7 ORDER BY sum DESC;
UPDATE part SET id = (SELECT sum(size) FROM part) WHERE id = 3;
UPDATE part SET size = (SELECT sum(size) FROM part) WHERE id = 3 RETURNING size;

-- DISTINCT inside an aggregate, and for whole rows.
SELECT count(DISTINCT item), count(DISTINCT shop), sum(DISTINCT amount) FROM sale;
SELECT shop, count(DISTINCT item) FROM sale GROUP BY shop ORDER BY shop;
SELECT DISTINCT shop FROM sale ORDER BY shop;
SELECT DISTINCT shop, item FROM sale WHERE item = 'nut' ORDER BY shop, item;

-- The separator is an argument too, so two rows that only differ in it are both there.
CREATE TABLE word (t text, sep text);
INSERT INTO word VALUES ('b', ','), ('a', ';'), ('a', ','), (NULL, '-'), ('a', ','), ('c', NULL);
SELECT string_agg(DISTINCT t, sep) FROM word;
SELECT string_agg(DISTINCT t, '/') FROM word;

-- With a cast, a column is another expression, also if its values stay as they are.
SELECT amount::bigint, count(*) FROM sale GROUP BY amount::bigint ORDER BY amount::bigint;
SELECT amount, count(*) FROM sale GROUP BY amount::bigint;
SELECT shop FROM sale GROUP BY shop::varchar;
SELECT shop::text, count(*) FROM sale GROUP BY shop ORDER BY 1;
SELECT DISTINCT amount FROM sale ORDER BY amount::bigint;

-- A cast that PostgreSQL makes by itself is the same as one in the text.
CREATE TABLE stock (code varchar(3), size int, more bigint, weight double precision);
INSERT INTO stock VALUES ('A', 1, 1, 1.5), ('a', 1, 1, 1.5), ('b', 2, NULL, 2.5);
SELECT lower(code), count(*) FROM stock GROUP BY lower(code::text) ORDER BY lower(code);
SELECT code || '!', code = 'a', min(code) FROM stock GROUP BY code::text || '!', code::text = 'a', code ORDER BY code;
SELECT weight + size, coalesce(more, size), count(*) FROM stock
    GROUP BY weight + size::float8, coalesce(more, size::bigint) ORDER BY weight + size::float8;
SELECT DISTINCT lower(code) FROM stock ORDER BY lower(code::text);
SELECT upper(code) FROM stock GROUP BY code::text ORDER BY upper(code);
SELECT code FROM stock GROUP BY code::text;

-- A sum of floats is an error if it leaves the range at any step, and for a mean the squares count as well.
CREATE TABLE wide (id int, x float8);
INSERT INTO wide VALUES (1, 1e308), (2, 1e308), (3, '-Infinity'), (4, 1e200), (5, 1e200), (6, -1e200), (7, 'NaN');
SELECT sum(x) FROM wide WHERE id < 4;
SELECT avg(x) FROM wide WHERE id < 4;
SELECT sum(x), avg(x) FROM wide WHERE id IN (3, 4, 7);
SELECT sum(x) FROM wide WHERE id IN (4, 5, 6);
SELECT avg(x) FROM wide WHERE id IN (4, 5, 6);
SELECT sum(x), avg(x) FROM wide WHERE id = 1;
SELECT sum(x), avg(x) FROM wide WHERE id = 3;

-- A sum of integers has room for more than an integer.
CREATE TABLE much (n int);
INSERT INTO much VALUES (2147483647), (2147483647), (2);
SELECT sum(n), max(n) FROM much;

-- Groups over a join.
CREATE TABLE shop (name text, city text);
INSERT INTO shop VALUES ('north', 'Oslo'), ('south', 'Rome'), ('west', 'Cork');
SELECT s.city, count(x.id), sum(x.amount) FROM shop s LEFT JOIN sale x ON x.shop = s.name GROUP BY s.city ORDER BY s.city;

-- A column has to be in GROUP BY or inside an aggregate. A primary key in GROUP BY stands for its whole row.
SELECT shop, amount FROM sale GROUP BY shop;
SELECT shop, count(*) FROM sale;
SELECT id, shop FROM sale GROUP BY id ORDER BY id LIMIT 2;
SELECT shop FROM sale WHERE count(*) > 1;
SELECT sum(count(*)) FROM sale;
SELECT sum(shop) FROM sale;
SELECT shop FROM sale GROUP BY count(*);
SELECT count(*) FROM sale GROUP BY 2;
