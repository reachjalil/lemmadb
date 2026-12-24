-- Arithmetic, comparisons and CASE, with the errors at their edges.

-- Precedence and direction.
SELECT 2 + 3 * 4, (2 + 3) * 4, 10 - 4 - 3, 100 / 10 / 2, -2 * -3, 2 - -1;
SELECT NOT true OR true, NOT (true OR true), 1 + 1 = 2 AND 2 < 3, NOT 1 = 2;
SELECT 'a' || 'b' = 'ab', 1 + 2 || 'x', 5 - 2 > 2 OR false;
-- Comparisons don't chain.
SELECT 1 < 2 = true;
SELECT (1 < 2) = true;

-- Division of integers cuts towards zero, and the rest has the sign of the dividend.
SELECT 7 / 2, -7 / 2, 7 / -2, -7 / -2;
SELECT 7 % 2, -7 % 2, 7 % -2, -7 % -2;
SELECT 7 / 2::double precision;

-- Nothing divides by zero, not even zero or infinity.
SELECT 1 / 0;
SELECT 1 % 0;
SELECT 0::double precision / 0;
SELECT 'Infinity'::double precision / 0;

-- A result that doesn't fit its type is an error. The type is the wider one of the two sides. A literal is an
-- integer if it fits, and the minus belongs to it.
SELECT 2147483647 + 1;
SELECT -2147483648 - 1;
SELECT 65536 * 65536;
SELECT 2147483647 + 1::bigint;
SELECT 9223372036854775807 + 1;
SELECT 3037000500 * 3037000500;
SELECT 32767::smallint + 1::smallint;
SELECT 32767::smallint + 1;
SELECT 1e308::double precision * 10;
SELECT 1e-308::double precision * 1e-308::double precision;

-- The least integer has no opposite, but its rest by -1 is 0.
SELECT -(-2147483648);
SELECT (-2147483648) / (-1);
SELECT (-2147483648) % (-1), (-9223372036854775808) % (-1);
SELECT (-9223372036854775808) / (-1);

-- CASE stops at the first true branch, so it can guard a division.
CREATE TABLE ratio (id int, up int, down int);
INSERT INTO ratio VALUES (1, 10, 5), (2, 7, 0), (3, NULL, 2), (4, -9, 2);
SELECT id, CASE WHEN down <> 0 THEN up / down END FROM ratio ORDER BY id;
SELECT id, up / down FROM ratio ORDER BY id;
SELECT id, CASE down WHEN 0 THEN 'none' WHEN 2 THEN 'two' ELSE 'other' END AS kind FROM ratio ORDER BY id;
SELECT CASE WHEN false THEN 1 END;

-- AND and OR stop early as well.
SELECT id FROM ratio WHERE down <> 0 AND up / down > 1 ORDER BY id;

-- Comparisons.
SELECT 1 < 2, 1 <= 1, 1 > 2, 2 >= 3, 1 <> 1, 1 != 2;
SELECT 5 BETWEEN 1 AND 5, 5 BETWEEN 5 AND 1, 5 NOT BETWEEN 1 AND 4;
SELECT 3 IN (1, 2, 3), 3 NOT IN (1, 2, 3), 'b' IN ('a', 'b');
SELECT id FROM ratio WHERE up IN (10, -9) ORDER BY id;
-- Two values without a type are texts to each other. Beside a column, one is what the column is.
SELECT id, '07' IN (up, '7'), '07' NOT IN ('7', up, '8'), '07' IN ('seven', up) FROM ratio ORDER BY id;
-- A list ends at the first value that is equal. Two or more without a column come before all others.
SELECT id, 10 IN (10, up / down), 10 IN (up / down, 10, 11) FROM ratio ORDER BY id;
SELECT id, 10 IN (up / down, id) FROM ratio ORDER BY id;

-- The type of an expression with several branches is the one that all of them fit in.
SELECT coalesce(NULL, 1::smallint, 2::bigint), CASE WHEN true THEN 1 ELSE 2.5::double precision END;
SELECT CASE WHEN true THEN 1 ELSE 'x' END;
SELECT coalesce(1, true);
-- PostgreSQL has these two in one group of types, and names the cast that is missing.
SELECT coalesce(NULL::uuid, '\x00'::bytea);
SELECT CASE WHEN true THEN NULL::uuid ELSE '\x00'::bytea END;

-- Functions of numbers.
SELECT abs(-5), abs(-2.5::double precision), greatest(1, 3, NULL, 2), least(1, 3, NULL, 2), greatest(NULL, NULL);
SELECT abs(-2147483648);
