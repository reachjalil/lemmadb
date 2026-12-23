-- How the values of each type are written, checked and shown.

-- A boolean has many spellings, and the start of one is enough if it can't mean two things.
SELECT 'yes'::boolean, 'on'::boolean, '1'::boolean, ' F '::boolean, 'tr'::boolean, 'of'::boolean;
SELECT 'o'::boolean;
SELECT 'maybe'::boolean;
SELECT 5::boolean, 0::boolean, true::int, true::text;

-- Integers: both ends of each type, and one step past them.
CREATE TABLE whole (small smallint, normal integer, large bigint);
INSERT INTO whole VALUES (-32768, -2147483648, -9223372036854775808);
INSERT INTO whole VALUES (32767, 2147483647, 9223372036854775807);
SELECT * FROM whole ORDER BY small;
INSERT INTO whole (small) VALUES (32768);
INSERT INTO whole (normal) VALUES (-2147483649);
INSERT INTO whole (large) VALUES ('9223372036854775808');
SELECT 40000::smallint;
SELECT '40000'::smallint;

-- Text to a number: spaces may stand around it, and not in it.
SELECT ' 42 '::int, '-7'::int, '+7'::int, '0x1F'::int, '1_000'::int;
SELECT '4 2'::int;
SELECT ''::int;
SELECT '1.5'::int;

-- A double shows the fewest digits that give the same number back.
CREATE TABLE measure (id int, x double precision);
INSERT INTO measure VALUES (1, 0.1), (2, 1e15), (3, 1e16), (4, 123456789012345678), (5, 0.0001), (6, 0.00001),
  (7, 1.7976931348623157e308), (8, 5e-324), (9, -2.5), (10, 'NaN'), (11, 'Infinity'), (12, '-Infinity'), (13, NULL);
-- NaN equals itself and is greater than all other numbers, so that a sort and an index can hold it.
SELECT * FROM measure ORDER BY x;
SELECT id FROM measure WHERE x = 'NaN';
SELECT id FROM measure WHERE x > 1e300 ORDER BY id;
SELECT 0.1::double precision + 0.2::double precision, 1::double precision / 3;
SELECT '1e309'::double precision;
-- Without quotes, such a number is a numeric first.
SELECT 1.5e309::double precision;
SELECT id FROM measure WHERE x > -.25e-330;
SELECT 1::double precision < 1e131072;
SELECT 'one'::double precision;

-- A half goes to the even neighbour.
SELECT 0.5::double precision::int, 1.5::double precision::int, 2.5::double precision::int, (-1.5)::double precision::int;
SELECT 3e9::double precision::int;
SELECT 'NaN'::double precision::bigint;

-- varchar(n) counts characters, not bytes. Only spaces may be cut off without a cast.
CREATE TABLE short (id int, name varchar(3));
INSERT INTO short VALUES (1, 'abc'), (2, 'äöü'), (3, 'a      ');
INSERT INTO short VALUES (4, 'abcd');
INSERT INTO short VALUES (4, 'abcd'::varchar(3));
SELECT id, name || '|' FROM short ORDER BY id;

-- A name is a text that ends with the last character within 63 bytes. Users, databases and schemas have one.
CREATE TABLE named (who name PRIMARY KEY, what text);
INSERT INTO named VALUES ('0123456789012345678901234567890123456789012345678901234567890123456789', 'digits'),
  ('01234567890123456789012345678901234567890123456789012345678901é', 'é would be the bytes 63 and 64');
SELECT * FROM named ORDER BY who;
INSERT INTO named VALUES ('012345678901234567890123456789012345678901234567890123456789012 and more', '');
SELECT what FROM named WHERE who = '0123456789012345678901234567890123456789012345678901234567890129999999';
SELECT what FROM named WHERE who = '0123456789012345678901234567890123456789012345678901234567890129999999'::text;
-- A boolean becomes the letter that is shown for it, and only a text gets the whole word.
SELECT true::name, false::name, true::text, true::varchar, 5::name, 1.5::double precision::name, '2024-02-29'::date::name;
INSERT INTO named VALUES (true, true), (6, 6);
SELECT * FROM named WHERE who IN ('t', 'true', '6') ORDER BY who;
SELECT 'lower Case'::name, name 'x' || 'y', length('é'::name), 'b'::name > 'a'::name, 'a'::name = 'a'::varchar;
SELECT pg_typeof(current_schema), pg_typeof(current_database()), pg_typeof(current_user), pg_typeof(session_user);
SELECT pg_typeof(current_schema || 'x'), pg_typeof(upper(current_schema)), pg_typeof(max(current_schema));
SELECT pg_typeof(coalesce(who, what)), pg_typeof(coalesce(what, who)), pg_typeof(coalesce(what::varchar, who)),
  pg_typeof(nullif(who, what)), pg_typeof(nullif('x', who)), pg_typeof(CASE WHEN true THEN what ELSE who END) FROM named;
SELECT current_schema + 1;
SELECT NOT current_schema;
SELECT coalesce(current_schema, 1);
INSERT INTO whole (small) VALUES (current_schema);

-- Bytes go in as hexadecimal digits or as text with octal escapes, and come out as digits.
SELECT '\xDEADbeef'::bytea, 'abc'::bytea, 'a\000b\\'::bytea, ''::bytea;
SELECT '\xabc'::bytea;
SELECT '\xzz'::bytea;
SELECT '\x00'::bytea < '\x0000'::bytea, '\xff'::bytea > '\x00ff'::bytea;

-- A uuid may have capitals, braces and no hyphens. It is always shown in one way.
SELECT 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'::uuid;
SELECT '{a0eebc999c0b4ef8bb6d6bb9bd380a11}'::uuid;
SELECT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1'::uuid;

-- Numbers of different types compare by value. A literal in quotes takes the type of the other side.
SELECT 1::smallint = 1::bigint, 1 = 1.0::double precision, 2 > '1', 'b'::text > 'a'::varchar(1);
SELECT 1 = 'one';
SELECT true = 1;
SELECT 'nothing'::nothing;
