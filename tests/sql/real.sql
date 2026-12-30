-- Floating point of 32 bits: real, float4, and float(n) for up to 24 bits.
SELECT 1.1::real, 1.1::float4, 1.1::float(24), 1.1::float(25), real '1.5', pg_typeof(1::float(1)), pg_typeof(1::float(53)), pg_typeof(1::float);
SELECT 1::float(0);
SELECT 1::float(54);
SELECT 1::float(-1);
SELECT 1::real(5);
SELECT 1::float4(5);

-- As many digits as it takes to read the same number again
SELECT 999999::real, 1000000::real, 0.0001::real, 0.00001::real, 123456.7::real, 16777217::real, 0.1::real, 1e10::real, 8.5e9::real, 1e23::real;
SELECT '3.4028235e38'::real, '1.17549435e-38'::real, '1e-45'::real, '-inf'::real, 'NaN'::real, ' +.5 '::real;
SELECT '3.5e38'::real;
SELECT '1e-46'::real;
SELECT 'one'::real;
SELECT ''::real;

-- Casts. A whole number goes straight to the nearest real, and a numeric gets six digits.
SELECT 9223372036854775807::real, 9007199791611905::real, 1.1::real::float8, 1.1::float8::real, 123456789::real::numeric, 0.1::real::numeric, 1.45::real::numeric(3, 1);
SELECT 1.5::real::int, 2.5::real::int, -2.5::real::smallint, 1e10::real::bigint, 1.5::real::text || '!', 1.5::real::varchar(2), concat(1.1::real, 1e10::real);
SELECT 1e10::real::int;
SELECT 'NaN'::real::bigint;
SELECT 1e39::float8::real;
SELECT 1e-46::float8::real;
SELECT 1e39::real;
SELECT 1e-46::real;
SELECT true::real;
SELECT 1.5::real::boolean;

-- Two reals give a real, and a real with any other number gives a double precision.
SELECT 0.1::real + 0.2::real, 1::real / 3::real, 1.1::real * 3::real, 1.1::real - 1, 1.1::real * 1.5, 1.1::real + 1::float8, 1.5::real + '1', - 1.5::real;
SELECT pg_typeof(1::real + 1::real), pg_typeof(1::real + 1), pg_typeof(1.5 * 1::real), pg_typeof(1::real + '1'), pg_typeof(- 1::real), pg_typeof(abs(1::real)), pg_typeof(sqrt(1::real));
SELECT 3e38::real + 3e38::real;
SELECT 1e-30::real * 1e-30::real;
SELECT 1e-30::real / 1e30::real;
SELECT 1::real / 0;
SELECT 1.5::real % 1;
SELECT abs(-1.1::real), sign(-1.1::real), floor(-1.1::real), round(2.5::real), sqrt(2::real), power(2::real, 3), exp(0::real);
SELECT round(1.1::real, 1);
SELECT mod(3::real, 2);

-- Beside another number it is compared as a double precision, and so 1.1 isn't equal.
SELECT 1.1::real = 1.1, 1.1::real = 1.1::float8, 1.1::real = '1.1', 1.1::real = 1.1::real, 1.5::real = 1.5, 2::real = 2, 1.1::real > 1.1, 'NaN'::real = 'NaN', 'NaN'::real > 'inf';
SELECT 1.1::real IS DISTINCT FROM 1.1, 1.1::real BETWEEN 1.1 AND 2, CASE 1.1::real WHEN 1.1 THEN 1 WHEN '1.1' THEN 2 END;
-- But two or more values in a list get one type.
SELECT 1.1::real IN (1.1), 1.1::real IN (1.1, 2), 1.1::real IN (1.1, NULL), 1.1::real IN (1.1, 1::float8), 1.1::real NOT IN (1.1, 2);
SELECT 1.1 IN (1.1::real, 2), 1.1 IN (1.1::real), 1.1::float8 IN (1.1::real, 2), 2 IN (1.1::real, 2.0), 1.1::real IN (SELECT 1.1);
SELECT 'x' IN (1.1::real, 2);
SELECT 1.1::real IN (1.1, 'x'::text);

CREATE TABLE sample (id int PRIMARY KEY, x real UNIQUE, y float4 DEFAULT 1.1 CHECK (y > 0.5), n numeric, d double precision);
INSERT INTO sample VALUES (1, 1.1, 1.1, 1.1, 1.1), (2, 2.5, 1, 2.5, 2.5), (3, NULL, 3, 3, 3), (4, 3.14159274, DEFAULT, 3.14159274, 3.14159274), (5, 1e6, 0.6, 1e6, 1e6);
INSERT INTO sample VALUES (6, 1e40);
INSERT INTO sample VALUES (6, '1e40');
INSERT INTO sample VALUES (6, 1.10000001);
INSERT INTO sample VALUES (6, 6, 0.5);
SELECT * FROM sample ORDER BY x DESC;
SELECT id, x IN (1.1, y), x IN (1.1, 1.2, y), x IN (y, n), x IN (d, n), n IN (x, 1.1), n IN (x, 1.1, 2.5), d IN (x, n), n IN (d, 1.1, 5), id IN (x, 2.5, 1) FROM sample ORDER BY id;
SELECT id FROM sample WHERE x IN (1.1, 2.5) ORDER BY id;
SELECT id FROM sample WHERE x = 1.1 OR x = 2.5 OR x = 1000000 ORDER BY id;
SELECT id FROM sample WHERE x < 3::float8 ORDER BY x;
SELECT id FROM sample WHERE x = '1.1' OR x = 3.14159274::real ORDER BY id;
SELECT x, count(*) FROM sample GROUP BY x HAVING max(x) IN (1.1, count(*)) ORDER BY x;
SELECT x, count(*) FROM sample GROUP BY x HAVING max(x) IN (1.1, max(n)) ORDER BY x;
SELECT a.id, b.id FROM sample a JOIN sample b ON a.x = b.d ORDER BY 1, 2;
SELECT a.id, b.id FROM sample a JOIN sample b ON a.x = b.n::real ORDER BY 1, 2;
SELECT id FROM sample WHERE x = $1 \bind 1.1 \g
SELECT id FROM sample WHERE x IN ($1, $2) ORDER BY id \bind 1.1 2.5 \g
UPDATE sample SET x = x * 1e39::float8 WHERE id = 1;
UPDATE sample SET x = d, y = y + y WHERE id < 3 RETURNING x, y;

-- One type for many values
SELECT pg_typeof(coalesce(x, 1)), pg_typeof(coalesce(1.5, x)), pg_typeof(coalesce(d, x)), pg_typeof(greatest(id, x)), pg_typeof(CASE WHEN true THEN 1 ELSE x END) FROM sample LIMIT 1;
SELECT pg_typeof(nullif(x, 1)), pg_typeof(nullif(1, x)), pg_typeof(nullif(x, d)), pg_typeof(nullif(n, x)), pg_typeof(nullif('1', x)), nullif(1.1::real, 1.1), nullif(1.5::real, 1.5) FROM sample LIMIT 1;
SELECT x FROM sample UNION SELECT 1.1 ORDER BY 1;
SELECT x FROM sample UNION SELECT 1.1::float8 ORDER BY 1;
SELECT x FROM sample INTERSECT SELECT 1.1;
VALUES (1), (1.1), (1.1::real);

-- A sum of reals is one after each step, and a mean is a double precision.
SELECT sum(x), avg(x), min(x), max(x), stddev(x), variance(x), sum(DISTINCT x) FROM sample WHERE id < 4;
SELECT pg_typeof(sum(x)), pg_typeof(avg(x)), pg_typeof(max(x)), pg_typeof(stddev(x)) FROM sample;
SELECT sum(x), sum(x::float8), avg(x) FROM (VALUES (16777216::real), (1), (1)) AS few (x);
SELECT sum(x) FROM (VALUES (3e38::real), (3e38)) AS few (x);
SELECT avg(x), stddev(x) FROM (VALUES (3e38::real), (3e38)) AS few (x);

-- Hexadecimal integers in floating-point input round directly to the target type.
SELECT '0x10'::float4, '0x10'::float8, ' -0XFF '::real, '+0xdeadbeef'::float8;
SELECT '0x1000001'::float4, '0x20000000000001'::float8, '0X0'::float8;
SELECT '0x'::float8;
SELECT '0x1_0'::real;

-- Hexadecimal fractions use a binary exponent. Round once, including ties and subnormals.
SELECT '0x1.8p1'::float8, ' -0X.8P+3 '::real, '+0x1.'::float8, '0x1.ab'::real, '-0x0p99999'::float8;
SELECT '0x1.000001p0'::real, '0x1.00000100000000000001p0'::real, '0x1.000003p0'::real;
SELECT '0x1.00000000000008'::float8, '0x1.00000000000008000001'::float8, '0x1.00000000000018'::float8;
SELECT '0x1p-1074'::float8, '0x1.8p-1074'::float8, '0x1p-149'::real, '0x1.8p-149'::real;
SELECT '0x1.fffffep127'::real, '0x1.fffffffffffffp1023'::float8, '0x100000000000000000000000000000000p-128'::float8;
SELECT '0x1p-1075'::float8;
SELECT '0x1p-150'::float4;
SELECT '0x1.ffffffp127'::float4;
SELECT '0x1p1024'::float8;
SELECT '0x1p999999999999999999999'::float8;
SELECT '0xp3'::float8;
SELECT '0x.p3'::float8;
SELECT '0x1p+'::real;
SELECT '0x1p0x1'::float8;
SELECT '0x1.2.3'::real;
