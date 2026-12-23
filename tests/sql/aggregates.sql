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
SELECT sum(DISTINCT x) FROM (VALUES (1e100::float8), (-1e100), (1)) AS v (x); -- It would be 1 in the order of the rows.
SELECT shop, count(DISTINCT item) FROM sale GROUP BY shop ORDER BY shop;
SELECT DISTINCT shop FROM sale ORDER BY shop;
SELECT DISTINCT shop, item FROM sale WHERE item = 'nut' ORDER BY shop, item;

-- The separator is an argument too, so two rows that only differ in it are both there.
CREATE TABLE word (t text, sep text);
INSERT INTO word VALUES ('b', ','), ('a', ';'), ('a', ','), (NULL, '-'), ('a', ','), ('c', NULL);
SELECT string_agg(DISTINCT t, sep) FROM word;
SELECT string_agg(DISTINCT t, '/') FROM word;

-- ORDER BY inside of an aggregate. NULLs are last, or first with DESC, unless the text says something else.
SELECT string_agg(item, ', ' ORDER BY id DESC), string_agg(item, ', ' ORDER BY item, id) FROM sale;
SELECT string_agg(id::text, ' ' ORDER BY shop, amount DESC, id) FROM sale;
SELECT string_agg(id::text, ' ' ORDER BY shop DESC NULLS LAST, amount NULLS FIRST, id) FROM sale;
SELECT shop, string_agg(item || ' ' || amount, ', ' ORDER BY amount DESC), count(*), string_agg(item, ', ' ORDER BY id)
    FROM sale GROUP BY shop ORDER BY shop;
SELECT item FROM sale GROUP BY item HAVING string_agg(shop, '' ORDER BY id DESC) > 'n' ORDER BY string_agg(shop, '' ORDER BY id);
-- A number is a value there, and not a place.
SELECT string_agg(item, ', ' ORDER BY 1, id) FROM sale;
SELECT string_agg(item, ', ' ORDER BY nothing) FROM sale;
-- It shows in the last digit of a sum too, and in which of two equal numbers comes out.
CREATE TABLE step (id int PRIMARY KEY, x float8, n numeric);
INSERT INTO step VALUES (1, 1e16, 1.0), (2, -1e16, 1.00), (3, 1, NULL);
SELECT sum(x ORDER BY id), sum(x ORDER BY id DESC), avg(x ORDER BY x DESC NULLS LAST) FROM step;
SELECT max(n ORDER BY id), max(n ORDER BY id DESC), min(n ORDER BY n, id), min(n ORDER BY n DESC, id DESC) FROM step;
SELECT string_agg(id::text, ' ' ORDER BY n DESC, id DESC) FROM step;
-- With DISTINCT, only what is an argument can decide the order.
SELECT string_agg(DISTINCT item, ', ' ORDER BY item DESC), count(DISTINCT amount ORDER BY amount) FROM sale;
SELECT string_agg(DISTINCT t, sep ORDER BY sep DESC, t), string_agg(DISTINCT t, sep ORDER BY sep NULLS FIRST) FROM word;
SELECT string_agg(DISTINCT item, ', ' ORDER BY id) FROM sale;
SELECT string_agg(DISTINCT item, ', ' ORDER BY item, item || '!') FROM sale;
-- The rows that belong to a row, as many programs ask for them
SELECT s.id, (SELECT string_agg(o.item, ', ' ORDER BY o.amount DESC, o.id) FROM sale o WHERE o.shop = s.shop) AS items
    FROM sale s ORDER BY s.id;

-- FILTER leaves rows out of one aggregate.
SELECT count(*) FILTER (WHERE amount > 2), count(*), sum(amount) FILTER (WHERE shop IS NULL), max(id) FILTER (WHERE id < 5) FROM sale;
SELECT shop, count(*) FILTER (WHERE item = 'nut'), string_agg(item, ', ' ORDER BY id DESC) FILTER (WHERE amount IS NOT NULL)
    FROM sale GROUP BY shop ORDER BY shop;
SELECT count(DISTINCT item) FILTER (WHERE id > 5), sum(amount) FILTER (WHERE false), count(*) FILTER (WHERE NULL) FROM sale;
SELECT item FROM sale GROUP BY item HAVING count(*) FILTER (WHERE amount > 1) > 1 ORDER BY count(*) FILTER (WHERE id > 1);
SELECT s.id, (SELECT count(*) FILTER (WHERE o.id > s.id) FROM sale o WHERE o.shop = s.shop) AS later FROM sale s ORDER BY s.id;
-- For a row that is left out, nothing else is worked out.
SELECT sum(10 / (id - 1)) FILTER (WHERE id > 1),
    string_agg(item, (10 / (id - 1))::text ORDER BY 10 / (id - 1), id) FILTER (WHERE id > 1) FROM sale;
SELECT string_agg(item, ', ' ORDER BY 10 / (id - 1)) FROM sale;
-- A random condition is asked once for each row, so an item never comes without what stands between two of them.
SELECT string_agg('ab', 'c' ORDER BY id) FILTER (WHERE random() < 0.5) LIKE '%aba%' FROM generate_series(1, 200) AS id;
SELECT count(*) FILTER (WHERE amount) FROM sale;
SELECT count(*) FILTER (WHERE count(*) > 1) FROM sale;
SELECT * FROM lower('A') filter (name) WHERE filter.name = 'a';
SELECT lower('A' ORDER BY 1);
SELECT lower('A') FILTER (WHERE true);
SELECT string_agg(item, ', ' ORDER BY max(id)) FROM sale;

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
SELECT count() FROM sale;
SELECT pg_catalog.count() FROM sale;
SELECT sum() FROM sale;
