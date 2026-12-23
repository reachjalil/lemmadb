-- Functions: what they give at the edges, and what they refuse.

-- Text is counted in characters, from 1. A start before the text takes from the length.
SELECT substr('héllo', 2, 3), substr('hello', 4), substr('hello', 4, 10), substr('hello', 9), substr('hello', 2, 0);
SELECT substr('hello', 0, 3), substr('hello', -1, 4), substr('hello', -5, 2), substring('hello', 2, 2);
SELECT substr('hello', 2, -1);
SELECT left('héllo', 2), left('hello', -2), left('hello', 99), right('héllo', 4), right('hello', -2), right('hello', -99);
SELECT strpos('hello', 'l'), strpos('hello', 'x'), strpos('hello', ''), strpos('日本語', '語');
SELECT position('l' IN 'hello'), position('x' || 'y' IN 'hello'), position('' IN 'hello'), position(NULL IN 'hello');
SELECT substring('hello' FROM 2), substring('hello' FROM 2 FOR 3), substring('hello' FOR 2), substring('hello' FROM -1 FOR 4);
SELECT substring('hello' FROM 2 FOR -1);
SELECT position('l', 'hello');
SELECT length('日本'), char_length('日本'), octet_length('日本'), length('\x00ff'::bytea), octet_length('\x00ff'::bytea);

-- All occurrences are replaced, from the left, and none of an empty text.
SELECT replace('banana', 'an', 'AN'), replace('aaa', 'aa', 'b'), replace('abc', '', 'x'), replace('abc', 'b', '');

-- Without a second argument they take spaces away, and otherwise each character that is in it.
SELECT '[' || btrim('  a b ') || ']', '[' || ltrim('  a b ') || ']', '[' || rtrim('  a b ') || ']';
SELECT btrim('xyabcxyz', 'zyx'), ltrim('aabb', 'a'), rtrim('aabb', 'b'), btrim('abc', ''), btrim('ääbä', 'ä');
SELECT trim('  a '), trim(LEADING 'x' FROM 'xxaxx'), trim(TRAILING 'x' FROM 'xxaxx'), trim(BOTH FROM ' a '), trim('x' FROM 'xax');

-- concat leaves a NULL out, and everything else gives NULL for one.
SELECT concat('a', NULL, 1, true, '2024-02-29'::date), concat(NULL), concat(NULL) IS NULL;
SELECT upper(NULL), length(NULL), replace('a', NULL, 'b'), substr('a', NULL), left(NULL, 1), abs(NULL::int), mod(1, NULL);

-- Halves go to the even neighbour.
SELECT round(0.5::float8), round(1.5::float8), round(2.5::float8), round(-1.5::float8), round('NaN'::float8);
SELECT floor(-1.5::float8), ceil(-1.5::float8), ceiling(1.2::float8), floor('-Infinity'::float8), abs(-2.5::float8);
SELECT sqrt(2::float8), power(2, 10::float8), pow(2::float8, -1), power(0::float8, 0), power(1, 'NaN'::float8);
SELECT sqrt(-1::float8);
SELECT power(0::float8, -1);
SELECT power(-8::float8, 0.5::float8);
SELECT power(10::float8, 400);
SELECT mod(7, 3), mod(-7, 3), mod(7, -3), mod(7::smallint, 4::smallint), mod(7::bigint, 4);
SELECT mod(5, 0);
SELECT abs(-7), abs(-7::smallint), abs((-9223372036854775807)::bigint);
SELECT abs((-32768)::smallint);

-- The type of what a function gives follows from its arguments.
SELECT pg_typeof(1), pg_typeof(3000000000), pg_typeof('a'), pg_typeof(NULL), pg_typeof(true), pg_typeof(now());
SELECT pg_typeof(abs(1::smallint)), pg_typeof(1::smallint + 1), pg_typeof(1 + 1::bigint), pg_typeof(2 * 1::float8);
SELECT pg_typeof(length('a')), pg_typeof('a'::varchar(3)), pg_typeof('a'::varchar(3) || 'b'), pg_typeof(concat(1, 2));
SELECT current_schema, current_schema(), current_user = session_user, current_database() IS NULL, version() LIKE 'PostgreSQL 18%';

-- For these there is no such function, or more than one.
SELECT nothing(1);
SELECT length(5);
SELECT upper();
SELECT upper('a', 'b');
SELECT substr('hello', 'a');
SELECT abs('a'::text);

-- Over many rows
CREATE TABLE vote (id int, says bool, why text);
INSERT INTO vote VALUES (1, true, 'a'), (2, true, 'b'), (3, NULL, NULL), (4, false, 'c');
SELECT bool_and(says), bool_or(says), every(says) FROM vote;
SELECT bool_and(says), bool_or(says) FROM vote WHERE id < 4;
SELECT bool_and(says), bool_or(says), string_agg(why, ',') FROM vote WHERE id = 3;
SELECT string_agg(why, ', ') FROM vote;
SELECT string_agg(why, '') FROM vote WHERE id < 3;
SELECT string_agg(why, NULL) FROM vote;
SELECT string_agg(id, ',') FROM vote;
SELECT bool_and(id) FROM vote;
SELECT upper(string_agg(why, '-')) FROM vote HAVING count(*) > 3;

-- In FROM, a function can give rows.
SELECT * FROM generate_series(1, 3);
SELECT n, n * n AS square FROM generate_series(5, 1, -2) AS n;
SELECT * FROM generate_series(3, 1);
SELECT s FROM generate_series(1, 3) AS s WHERE s <> 2;
SELECT * FROM generate_series(1, 3, 0);
SELECT * FROM generate_series(9223372036854775806, 9223372036854775807);
SELECT v.id, n FROM vote v JOIN generate_series(1, 2) AS n ON n <= v.id AND v.id < 3 ORDER BY v.id, n;
