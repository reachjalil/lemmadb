-- Integers as their bits: & and, | or, # either but not both, ~ not, << and >> moved. And ^, which is a power.

SELECT 12 & 10, 12 | 10, 12 # 10, ~12, 12 << 2, 12 >> 2;
SELECT -17 & 5, -17 | 5, -17 # 5, ~(-17), ~0, -17 << 2, -17 >> 2;
SELECT (-9223372036854775808) # (-1), ~9223372036854775807, 9223372036854775807 & -2, 3000000000 | 1;

-- The wider type of the two sides, but a count doesn't widen what is moved.
SELECT pg_typeof(1::smallint & 1::smallint), pg_typeof(1::smallint | 1), pg_typeof(1 # 1::bigint), pg_typeof(~1::smallint), pg_typeof(1::smallint << 1), pg_typeof(1::bigint >> 1), pg_typeof(1 << 1::smallint);

-- What is moved over the left edge is gone, and may leave the sign. On the right, the sign fills up.
SELECT 1 << 30, 1 << 31, 3 << 31, 2147483647 << 1, 1::bigint << 63, 1::smallint << 15, 32767::smallint << 8, 1::smallint << 16;
SELECT -3 >> 1, -3 >> 31, (-3)::bigint >> 63, (-3)::smallint >> 15, (-3)::smallint >> 16, 2147483647 >> 30;
-- Of the count, only the last 5 bits count, and 6 for a bigint.
SELECT 1 << 32, 1 << 33, 1 << -1, 1 << 63, -3 >> 32, -3 >> -1;
SELECT 1::bigint << 64, 1::bigint << 100, 1::bigint << -1, (-3)::bigint >> 64;
SELECT 1::smallint << 31, 1::smallint << 32, 1::smallint << -17, (-3)::smallint >> 32;

-- Before a comparison and behind a sum. ~ takes a whole sum, and ^ comes behind a minus and before a product.
SELECT 2 + 3 & 1, 2 * 3 & 2, 7 & 3 = 3, 1 | 2 & 4, 1 & 2 | 4, 1 << 2 + 1, 1 << 2 << 3, 64 >> 2 >> 1, 5 & 1 < 3 | 4;
SELECT 1 & 3 || 'a', 'a' || (1 & 3), 1 & 3 IS NULL, 1 & 3 IN (1, 2), NOT 1 & 1 = 1, 1 & 3 BETWEEN 1 | 0 AND 2 | 1;
SELECT ~1 + 1, ~1 & 3, - ~1, ~ -1, ~ ~1, ~1 * 2, 2 * ~5 - 3, - ~1 + 1, 5 - ~1 + 1, 1 - ~2, ~1 = -2, NOT ~1 = -2;
SELECT 2 ^ 3 ^ 2, 2 * 3 ^ 2, -2 ^ 2, 2 ^ -1, 2 ^ -1 ^ 2, 1 + 2 ^ 2, 2 ^ 3 * 2, 5 - 2 ^ 2;
SELECT 1&3, 1#2, 1<<2, 8>>1, 5 & ~1, 1<<-31;

-- NULL, and what has no type
SELECT NULL & 1, 1 | NULL, ~NULL::int, 1 << NULL, NULL >> 1, NULL ^ 2;
SELECT '5' & 3, 3 | '4', '1' << 2, 1::bigint << '2', '3' & 1::smallint, pg_typeof('1' << 1), pg_typeof('2' ^ '3');
SELECT '5' & '3';
SELECT ~'1';
SELECT NULL << 1::smallint;
SELECT 'a' & 1;
SELECT '3000000000' & 1;
SELECT 1 << 'x';

-- Only integers have bits, and the count is no bigint.
SELECT 1.5 & 1;
SELECT 1 | 2.0::double precision;
SELECT true & false;
SELECT ~1.5;
SELECT 1 # 'a'::text;
SELECT 1 << 1::bigint;
SELECT 'a' || 1 & 3;
SELECT ~2 ^ 2;

-- A power is a double precision, or a numeric beside one.
SELECT 2 ^ 3, 2 ^ 0.5, 2.0 ^ 3, 2::real ^ 3, 2::double precision ^ 3.0, '2' ^ 3, 2.0 ^ '3', 1.5 ^ -3, 0 ^ 0;
SELECT pg_typeof(2 ^ 3), pg_typeof(2::bigint ^ 3::bigint), pg_typeof(2 ^ 3.0), pg_typeof(2::real ^ 3::real), pg_typeof(2.0 ^ 3::real);
SELECT 0 ^ -1;
SELECT (-8) ^ 0.5;
SELECT (-8)::double precision ^ 0.5;
SELECT 10 ^ 400;
SELECT 2 ^ 'x';
SELECT true ^ 1;
SELECT 2 ^ 3 % 5;

-- Over all rows of a group, without the NULLs
CREATE TABLE flags (g int, s smallint, i int, l bigint, n numeric);
INSERT INTO flags VALUES (1, 7, 7, 7, 1), (1, 3, 5, -1, 1), (2, 12, 12, 4611686018427387904, 1), (2, NULL, NULL, NULL, NULL), (3, NULL, NULL, NULL, 1), (4, -1, -2, -3, 1);
SELECT g, bit_and(s), bit_or(s), bit_xor(s), bit_and(i), bit_or(i), bit_xor(i), bit_and(l), bit_or(l), bit_xor(l) FROM flags GROUP BY g ORDER BY g;
SELECT bit_and(i), bit_or(i), bit_xor(i), pg_typeof(bit_and(s)), pg_typeof(bit_or(i)), pg_typeof(bit_xor(l)) FROM flags;
SELECT bit_and(i), bit_or(i), bit_xor(i) FROM flags WHERE false;
SELECT bit_xor(g), bit_xor(DISTINCT g), bit_and(i + 1) & 5 FROM flags;
SELECT bit_and(n) FROM flags;
SELECT bit_or('5');
SELECT bit_xor(*) FROM flags;
SELECT bit_xor(i, g) FROM flags;

SELECT i FROM flags WHERE i & 4 <> 0 ORDER BY i | 1;
SELECT i & 1, count(*) FROM flags GROUP BY i & 1 ORDER BY 1;

-- In a definition, which is kept as text
CREATE TABLE rights (flags int DEFAULT 1 | 2, CHECK (flags & 1 = 1), CHECK (~flags < ~(1 - 1)), CHECK ((~flags) + 1 < 2 ^ 2));
INSERT INTO rights VALUES (DEFAULT) RETURNING flags, flags ^ 2;
INSERT INTO rights VALUES (2);
UPDATE rights SET flags = flags | 4 RETURNING flags;
UPDATE rights SET flags = flags ^ 2 RETURNING flags;
UPDATE rights SET flags = flags << 1;
