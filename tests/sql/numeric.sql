-- Exact decimals: numeric, decimal and dec are one type.

-- A number with a point or an exponent is a numeric, and so is one that no bigint can be.
SELECT 0.1 + 0.2, 1e3, 1.50, .5, 5., 1e-7, 9223372036854775808, -9223372036854775808, 0x8000000000000000;
SELECT pg_typeof(1.0), pg_typeof(1e3), pg_typeof(9223372036854775808), pg_typeof(-9223372036854775808), pg_typeof(1 + 1.0),
  pg_typeof(1.0 + 1::float8), pg_typeof(1.5::dec(5, 1)), pg_typeof(5::decimal);
SELECT 1e131072;
SELECT 1e-16384;

-- A column with a scale rounds what goes into it, and a half goes away from 0.
CREATE TABLE sale (id int PRIMARY KEY, price numeric(8, 2) CHECK (price >= 0), tax decimal(4, 3) DEFAULT 0.19, note numeric);
INSERT INTO sale VALUES (1, 19.99, 0.07, 1.0), (2, 5, 0.0705, 1.00), (3, 2.345, '0.1', 1), (4, '0.004', 1e-1, NULL), (5, 7::bigint, 0, 'NaN');
INSERT INTO sale (id, price, note) VALUES (6, 0.125::float8, 0.1::float8), (7, 999999.994, -12345678901234567890.123);
SELECT * FROM sale ORDER BY id;
INSERT INTO sale VALUES (8, 999999.995);
INSERT INTO sale VALUES (8, 1000000);
INSERT INTO sale VALUES (8, -0.01);
INSERT INTO sale VALUES (8, -0.004) RETURNING price;
INSERT INTO sale VALUES (9, 'Infinity');
INSERT INTO sale VALUES (9, '1,5');
INSERT INTO sale VALUES (9, 'NaN') RETURNING price;
UPDATE sale SET price = price * 1.1, note = price * 1.1 WHERE id = 1 RETURNING price, note;
UPDATE sale SET price = price * 100000 WHERE id = 1;
SELECT 12345::numeric(5, 2);
SELECT 0.95::numeric(2, 2), 0.995::numeric(2, 2);
SELECT 0.0995::numeric(2, 3), 0.1::numeric(2, 3);
SELECT 12345::numeric(3, -2), (-150)::numeric(2, -2), 99950::numeric(3, -2);
CREATE TABLE wrong (n numeric(0));
CREATE TABLE wrong (n numeric(1001));
CREATE TABLE wrong (n numeric(5, 1001));
CREATE TABLE wrong (n numeric(-5, 2));

-- Equal numbers are equal, however many zeros they end with. The first one of a group is shown.
SELECT 1.0 = 1.00, 1 = 1.000, 0.0 = -0.0, 1.10 > 1.1, 1.0::text = 1.00::text, -12.34 < -12, 12 < 12.0001;
SELECT note, count(*) FROM sale WHERE id < 6 GROUP BY note ORDER BY note;
SELECT note FROM sale WHERE id < 4 UNION SELECT 1.000 ORDER BY 1;
SELECT count(*) FROM (SELECT note FROM sale INTERSECT SELECT 1.000) AS same;
SELECT note FROM sale WHERE id < 6 EXCEPT SELECT 1.000 ORDER BY 1;
SELECT count(*) FROM (SELECT note FROM sale EXCEPT ALL VALUES (1.0000), (1), (1), (1)) AS others;
VALUES (1), (2.50), (NULL) ORDER BY 1 DESC;
SELECT id FROM sale WHERE note = 1 ORDER BY id;
SELECT id FROM sale WHERE note IN (1.000, 2) ORDER BY id;
SELECT id, note FROM sale ORDER BY note DESC, id DESC;
SELECT id, note FROM sale WHERE id < 6 ORDER BY note NULLS FIRST, id;
SELECT DISTINCT note FROM sale ORDER BY note;
SELECT a.id, b.id FROM sale a JOIN sale b ON a.note = b.note WHERE a.id < 4 ORDER BY a.id, b.id;
SELECT a.id, b.id FROM sale a JOIN sale b ON a.note = b.tax * 10 ORDER BY a.id, b.id;
SELECT count(DISTINCT note), min(note), max(note), sum(DISTINCT note) FROM sale WHERE id < 4;
SELECT greatest(1.0, 1.00, 1), least(2, 1.50, 1.5), coalesce(NULL, 1.10), nullif(1.0, 1.00), nullif(1.0, 2);
SELECT CASE 1.0 WHEN 1.00 THEN 'same' END, CASE WHEN id = 1 THEN 1 ELSE 0.5 END FROM sale WHERE id < 3 ORDER BY id;
SELECT 1.0 IN (SELECT note FROM sale), 1.5 NOT IN (SELECT price FROM sale), EXISTS (SELECT 1 FROM sale WHERE note = 1.0000);

-- Those that aren't numbers: NaN equals itself and is greater than all others.
SELECT id FROM sale WHERE note = 'NaN' OR price > 1e100 ORDER BY id;
SELECT 'NaN'::numeric > 'Infinity', 'Infinity'::numeric > 1e1000, '-Infinity'::numeric < -1e1000, 'inf'::numeric = 'Infinity';
SELECT 'Infinity'::numeric - 'Infinity', 1 / 'Infinity'::numeric, 'Infinity'::numeric * 0, -'Infinity'::numeric, 0 * 'NaN'::numeric;
SELECT 'Infinity'::numeric::int;
SELECT 'NaN'::numeric::bigint;

-- An index and a key on a column with a scale. Another number type is no other number there.
CREATE TABLE rate (at numeric(10, 4) PRIMARY KEY, name text, low numeric(5, 1));
CREATE INDEX rate_low ON rate (low);
INSERT INTO rate VALUES (1.5, 'a', 10), (-1.5, 'b', 9.9), (0, 'c', -3), (100.25, 'd', 10.0), (0.0001, 'e', NULL);
INSERT INTO rate VALUES (1.50, 'twice', 1);
INSERT INTO rate VALUES (1.50001, 'twice', 1);
INSERT INTO rate VALUES (1.5, 'f', 2) ON CONFLICT (at) DO UPDATE SET name = excluded.name, low = rate.low + excluded.low RETURNING *;
SELECT name FROM rate WHERE at = 1.5;
SELECT name FROM rate WHERE at = 0;
SELECT name FROM rate WHERE at = 1.50001;
SELECT name FROM rate WHERE at = 100.25::float8;
SELECT name FROM rate WHERE at BETWEEN -2 AND 1 ORDER BY at;
SELECT name FROM rate WHERE at IN (0, 1.5, 7) ORDER BY at DESC;
SELECT name FROM rate WHERE low = 10 ORDER BY name;
SELECT at, low FROM rate ORDER BY at LIMIT 2;
SELECT min(at), max(at), min(low), max(low) FROM rate;
SELECT r.name, s.id FROM rate r JOIN sale s ON r.at = s.id + 0.5 ORDER BY s.id;

-- Arithmetic is exact, but for a quotient, which has 16 digits or more.
SELECT 1.10 + 2.2, 1.1 - 1.10, 1.5 * 1.50, -(1.50), 5.5 % 2, -5.5 % 2, 5.5 % -2, +1.5;
SELECT 1 / 3.0, 2 / 3.0, 10.0 / 4, 1.0 / 7000000, 123456789 / 0.001, 1e30 / 3, 1.00000000000000000000 / 3, 0 / 5.00;
SELECT 99999999999999999999 + 1, 99999999999999999999 * 99999999999999999999, 9223372036854775807 + 1.0;
SELECT 1.5 / 0;
SELECT 1.5 % 0.0;
SELECT 1e100000 * 1e100000;
SELECT length((1e-10000 * 1e-10000)::text), length((1e131071 + 1)::text);
SELECT 5.5::float8 % 2;
SELECT 1.5 || 2;
SELECT '1.5' + 1.5, 1.5 = '1.50', 2 * '0.1'::numeric;
SELECT 1.5 = true;

-- Functions.
SELECT abs(-1.50), sign(-0.5), sign(0.0), ceil(-1.20), ceiling(1.2), floor(-1.2), floor(1.0), mod(7.5, 2), div(-7.5, 2);
SELECT round(2.5), round(-2.5), round(0.49), round(1.255, 2), round(-1.255, 2), round(1.2, 5), round(1550, -2), round(49, -2);
SELECT trunc(2.9), trunc(-2.9), trunc(1.259, 2), trunc(1599, -2), round(1.5::float8), trunc(-1.5::float8), round(7, 2);
SELECT round(1.5::float8, 1);
SELECT sqrt(2.0), sqrt(4.00), sqrt(0.0), sqrt(1e-10), sqrt(1e41), sqrt(12345678901234567890123456789.0), sqrt(16);
SELECT sqrt(-1.0);
SELECT power(2.0, 10), power(1.05, 12), power(2, 0.5), power(0.5, -3), power(-2.0, 3), power(0.0, 0), pow(10.0, 20), power(2, 3);
SELECT power(1.5, 15), power(9.0, 0.5), power(1.0000001, 10000000), power(10, 100.5), power(2.0, -3000);
SELECT power(0.0, -1);
SELECT power(-8.0, 0.5);
SELECT power(10.0, 131072);
SELECT power(10.0, 1e30);
SELECT exp(1.0), exp(0.0), exp(-1.5), exp(100.0), exp(1), ln(2.0), ln(10.00), ln(1.0), ln(0.5), ln(1.000000001), ln(1e1000);
SELECT log(100.0), log(2.0), log10(0.001), log(2, 8), log(2.0, 1000), log(0.5, 3), log(1000), log10(1e5::float8);
SELECT exp(100000.0);
SELECT ln(0.0);
SELECT log(-1.0);
SELECT log(1.0, 5);
SELECT exp(1000::float8);
SELECT ln(0::float8);
SELECT gcd(12, 18), gcd(1.5, 2.25), gcd(-12::bigint, 18), gcd(0, 0), lcm(4, 6), lcm(1.5, 2.25), lcm(0, 3), lcm(-4, 6);
SELECT gcd((-2147483648)::int, 0);
SELECT lcm(2147483647, 2);

-- Sums and means are exact as well.
CREATE TABLE stock (kind text, n int, big bigint, small smallint, price numeric(6, 2), free numeric);
INSERT INTO stock VALUES ('a', 1, 9223372036854775807, 1, 1.10, 1), ('a', 2, 9223372036854775807, 2, 2.20, 0.001),
  ('b', 4, -5, 4, 0.05, 1e20), ('b', NULL, NULL, NULL, NULL, NULL), ('c', NULL, NULL, NULL, NULL, NULL);
SELECT kind, sum(n), sum(big), sum(small), sum(price), sum(free) FROM stock GROUP BY kind ORDER BY kind;
SELECT kind, avg(n), avg(big), avg(small), avg(price), avg(free) FROM stock GROUP BY kind ORDER BY kind;
SELECT avg(n), avg(n::float8), avg(DISTINCT n), sum(price) / count(*), round(avg(price), 2), avg(price) FROM stock;
SELECT pg_typeof(sum(n)), pg_typeof(sum(big)), pg_typeof(avg(n)), pg_typeof(sum(price)), pg_typeof(max(price)) FROM stock;
SELECT kind, sum(price) FROM stock GROUP BY kind HAVING sum(price) > 1.00 ORDER BY sum(price);
SELECT sum(x), avg(x), max(x), min(x) FROM (SELECT 1.5 AS x UNION ALL SELECT 'Infinity' UNION ALL SELECT -2) AS few;
SELECT sum(x), avg(x), max(x), min(x) FROM (SELECT 'Infinity'::numeric AS x UNION ALL SELECT '-Infinity') AS few;
SELECT sum(x), avg(x), max(x), min(x) FROM (SELECT 'NaN'::numeric AS x UNION ALL SELECT 1) AS few;
SELECT avg('1');

-- How far numbers are spread. One of them is no sample.
SELECT kind, stddev(n), stddev_samp(n), stddev_pop(n), variance(n), var_samp(n), var_pop(n) FROM stock GROUP BY kind ORDER BY kind;
SELECT stddev(big), var_pop(big), stddev(small), stddev(price), variance(price), stddev_pop(free), var_samp(DISTINCT free) FROM stock;
SELECT stddev(n::float8), variance(n::float8), stddev_pop(n::float8), var_pop(n::float8), stddev(DISTINCT n::float8) FROM stock;
SELECT stddev(x), variance(x), stddev_pop(x), var_pop(x) FROM (VALUES (1.50), (2.25), (7.125)) AS few (x);
SELECT stddev(x), variance(x), stddev_pop(x), var_pop(x) FROM (VALUES (0.1), (0.10), (NULL)) AS few (x);
SELECT stddev(x), var_pop(x), stddev(x::float8), var_pop(x::float8) FROM (VALUES (1), ('Infinity'::numeric)) AS few (x);
SELECT stddev(x), var_pop(x), stddev(x::float8), var_pop(x::float8) FROM (VALUES ('Infinity'::numeric)) AS few (x);
SELECT stddev(x), var_pop(x), stddev(x::float8), var_pop(x::float8) FROM (VALUES (1.5)) AS few (x);
SELECT variance(x) FROM (VALUES (1e200::float8), (-1e200)) AS few (x);
SELECT pg_typeof(stddev(n)), pg_typeof(var_pop(n::float8)), stddev('1') FROM stock;
SELECT stddev(true);

-- Casts.
SELECT 2.5::int, -2.5::int, 2.4999::bigint, 32767.4::smallint, 1.5::text || '!', 1.50::varchar(3), 1.25::float8, true::int::numeric;
SELECT 32767.5::smallint;
SELECT 2147483647.5::int;
SELECT 1e30::bigint;
SELECT 1e400::float8;
SELECT 0.1::float8::numeric, (1::float8 / 3)::numeric, 123456789012345678::float8::numeric, 1e-7::float8::numeric, 1e20::float8::numeric;
SELECT '1.5'::text::numeric, ' 1e2 '::numeric, '1_000.5'::numeric, 1.555::numeric(3, 1)::numeric(5, 3), 1.555::numeric(4, 3)::numeric;
SELECT 'one'::numeric;
SELECT ''::numeric;
SELECT 1.5::boolean;
SELECT 1.5::date;
SELECT true::numeric;

-- A parameter beside a numeric is one.
SELECT price FROM sale WHERE price = $1 \bind 5.00 \g
SELECT id FROM sale WHERE note < $1 ORDER BY id \bind 1.5 \g
SELECT $1 + 1.5 AS sum, $2::numeric(5, 1) AS cut, pg_typeof($1) \bind 1 2.25 \g
SELECT $1 + 1.5 \bind x \g
SELECT id FROM sale ORDER BY id LIMIT $1 OFFSET 1.5 \bind 1.4 \g
SELECT id FROM sale ORDER BY id LIMIT 1.5;

-- A key needs a scale in LemmaDB. These are fine in both databases.
CREATE TABLE plain (n numeric, m numeric(20, 6) UNIQUE);
INSERT INTO plain SELECT note, id / 7.0 FROM sale;
SELECT m FROM plain ORDER BY m;

-- Nondecimal integers can be wider than a machine word. The same input works as text.
SELECT '0x1F'::numeric, '-0o77'::numeric, ' +0B_1010_1100 '::numeric, '0x_f_f'::numeric(6,2);
SELECT '-0x0000'::numeric, '0x10_000'::numeric(3,-2), '0o1_7'::numeric(4,1);
SELECT '0xffffffffffffffffffffffffffffffff'::numeric, '0x100000000000000000000000000000000'::numeric;
SELECT 0x100000000000000000000000000000000, -0xFFFFFFFF_FFFFFFFF_FFFFFFFF_FFFFFFFF_FFFFFFFF;
SELECT '0x1.8p1'::numeric;
SELECT '0b_2'::numeric;
SELECT '0o8'::numeric;
SELECT '0x1__a'::numeric;
SELECT '0x1_'::numeric;
SELECT '0x'::numeric;
SELECT '0x100'::numeric(2,0);

-- The index compares numbers without their display scale. The row keeps it.
CREATE TABLE amounts (id int, a numeric, b numeric[], label text);
INSERT INTO amounts VALUES (1, 1.0, '{2.00,NULL}', 'one'), (2, 1.00, '{2.0,NULL}', 'two'), (3, NULL, NULL, 'none');
CREATE INDEX amount ON amounts (a);
CREATE INDEX by_array ON amounts (b);
CREATE INDEX together ON amounts (id, b, a);
SELECT id, a, b FROM amounts WHERE a = 1.000 ORDER BY id;
SELECT id, a, b FROM amounts WHERE b = '{2,NULL}' ORDER BY id;
SELECT id, a, b FROM amounts WHERE a = 1 AND id = 2 AND b = '{2.000,NULL}';
INSERT INTO amounts VALUES (4, 1, '[0:1]={2,NULL}', 'offset'), (5, 'NaN', '{}', 'empty');
SELECT id FROM amounts WHERE b = '{2,NULL}' ORDER BY id;
SELECT id FROM amounts WHERE b = '[0:1]={2.00,NULL}';
SELECT id FROM amounts WHERE a = 'NaN' AND b = '{}';
UPDATE amounts SET a = 3.00, b = '{3.50}' WHERE id = 1;
DELETE FROM amounts WHERE id = 2;
SELECT * FROM amounts WHERE b = '{3.5}';
SELECT * FROM amounts WHERE a IS NULL;
DROP INDEX by_array, amount, together;
DROP TABLE amounts;
CREATE TABLE exact (a numeric, b int);
CREATE INDEX ON exact (b, a);
DROP TABLE exact;

CREATE TABLE decimal_parent (a numeric PRIMARY KEY, label text);
INSERT INTO decimal_parent VALUES (1.0, 'first'), (2.00, 'second');
INSERT INTO decimal_parent VALUES (1.00, 'duplicate');
UPDATE decimal_parent SET a = 1.000 WHERE a = 2;
INSERT INTO decimal_parent VALUES (1.00, 'updated') ON CONFLICT (a) DO UPDATE SET label = excluded.label;
SELECT * FROM decimal_parent ORDER BY a;
CREATE TABLE decimal_child (a numeric REFERENCES decimal_parent(a) ON DELETE CASCADE);
INSERT INTO decimal_child VALUES (1.000), (2);
INSERT INTO decimal_child VALUES (3);
DELETE FROM decimal_parent WHERE a = 1;
SELECT * FROM decimal_child;
DROP TABLE decimal_child, decimal_parent;
CREATE TABLE price (item int, amount decimal, parts numeric[], UNIQUE (item, amount));
INSERT INTO price VALUES (1, 1.0, '{1.0,NULL}'), (2, 1.00, '{1.00,NULL}');
INSERT INTO price VALUES (1, 1.00, NULL);
CREATE UNIQUE INDEX amounts_unique ON price (amount);
CREATE UNIQUE INDEX parts_unique ON price (parts);
DELETE FROM price WHERE item = 2;
CREATE UNIQUE INDEX parts_unique ON price (parts);
INSERT INTO price VALUES (3, 2, '{1,NULL}');
INSERT INTO price VALUES (3, 2, '[0:1]={1,NULL}');
INSERT INTO price VALUES (3, NULL, NULL), (3, NULL, NULL);
CREATE UNIQUE INDEX amounts_unique ON price (amount) NULLS NOT DISTINCT;
SELECT * FROM price ORDER BY item, amount;
DROP TABLE price;
CREATE TABLE fixed_price (n numeric(8,2) PRIMARY KEY);
CREATE TABLE open_price (n numeric REFERENCES fixed_price ON UPDATE CASCADE);
INSERT INTO fixed_price VALUES (1);
INSERT INTO open_price VALUES (1.0);
UPDATE fixed_price SET n = 2;
SELECT * FROM open_price;
DROP TABLE open_price, fixed_price;
