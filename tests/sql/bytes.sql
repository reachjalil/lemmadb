-- What can be done with a bytea: the functions of a text, where each byte is a character, and some of its own.

SELECT substring('abcd'::bytea FROM 2 FOR 2), substr('abcd'::bytea, 2), substring('\x0061'::bytea, 1, 1), substring('abcd'::bytea, -5, 7), substring('abcd'::bytea FOR 2), substring('é'::bytea, 2);
SELECT substring('abcd'::bytea, 1, -1);
SELECT position('b'::bytea IN 'abc'::bytea), position('\x00'::bytea IN '\x6100'::bytea), position(''::bytea IN 'abc'::bytea), position('z'::bytea IN 'abc'::bytea), position('\xa9'::bytea IN 'é'::bytea);
SELECT overlay('abcdef'::bytea PLACING '\x00ff'::bytea FROM 3), overlay('abcdef'::bytea PLACING '\x00'::bytea FROM 3 FOR 2), overlay('abc'::bytea PLACING 'X' FROM 2);
SELECT overlay('abcdef'::bytea PLACING 'XY'::bytea FROM 0);
SELECT btrim('\x00616200'::bytea, '\x00'), ltrim('aab'::bytea, 'a'::bytea), rtrim('baa'::bytea, 'a'), trim('a'::bytea FROM 'aba'::bytea), trim(BOTH '\x00ff' FROM '\x00ff61ff'::bytea);
SELECT trim(' a '::bytea);
SELECT reverse('\x0001ff'::bytea), reverse(''::bytea), reverse('é'::bytea), pg_typeof(reverse('a'::bytea));
SELECT string_agg(b, ','), string_agg(b, NULL), string_agg(b, '\x00'::bytea) FROM (VALUES ('\x00'::bytea), (NULL), ('\xff'), ('\x00')) AS t (b);
SELECT string_agg(DISTINCT b, ''::bytea), string_agg(DISTINCT b, ',') FROM (VALUES ('\xff'::bytea), (NULL), ('\x00'), ('\xff')) AS t (b);
SELECT string_agg('a', ','::bytea), string_agg('a', ',') FROM generate_series(1, 3);
SELECT string_agg('a'::bytea, ','::text);

-- LIKE goes by bytes too, and ILIKE isn't there for them.
SELECT 'abc'::bytea LIKE 'a%'::bytea, '\x6100ff'::bytea LIKE 'a__', 'abc'::bytea NOT LIKE 'a%', 'é'::bytea LIKE '_', 'é'::bytea LIKE '__', '\x6100'::bytea LIKE '\x2500'::bytea, '\x6101'::bytea LIKE '\x2500'::bytea;
SELECT 'a%'::bytea LIKE 'a!%'::bytea ESCAPE '!', 'ab' LIKE 'a!%'::bytea ESCAPE '!'::bytea, 'a%'::bytea LIKE 'a\\%'::bytea, NULL LIKE 'a'::bytea, like_escape('a!%'::bytea, '!');
SELECT 'a'::bytea LIKE 'a\\'::bytea, 'ab'::bytea LIKE 'a\\'::bytea;
SELECT 'a'::bytea LIKE 'a'::bytea ESCAPE 'ab';
SELECT 'a'::bytea LIKE '\';
SELECT 'abc'::bytea ILIKE 'a%';
SELECT 'abc'::bytea NOT LIKE 'a%'::text;
SELECT 5 NOT ILIKE 'a%';

-- A byte or a bit at a place, which counts from 0. The first bit is the least one of its byte.
SELECT get_byte('\x00ff'::bytea, 1), get_byte('abc', 0::smallint), set_byte('abc', 1, 0), set_byte('abc', 0, 256), set_byte('abc'::bytea, 2, -1), get_byte(NULL, 0), set_byte('a', 0, NULL);
SELECT get_bit('\x4100'::bytea, 0), get_bit('A'::bytea, 6), get_bit('\x0080'::bytea, 15), get_bit('A', 1::bigint), set_bit('A'::bytea, 1, 1), set_bit('A'::bytea, 0, 0), set_bit('\x0000'::bytea, 15, 1), set_bit('A'::bytea, 0, 1);
SELECT get_byte('\x'::bytea, 0);
SELECT get_byte('abc', 3);
SELECT set_byte('abc', -1, 0);
SELECT get_bit('abc'::bytea, 24);
SELECT get_bit('abc'::bytea, 9223372036854775807);
SELECT set_bit('abc'::bytea, 24, 2);
SELECT set_bit('abc'::bytea, 0, 2);
SELECT get_byte('abc'::text, 0);
SELECT get_byte('abc', 1::bigint);

-- A text is in UTF-8, whatever way that is written.
SELECT convert_to('é', 'UTF8'), convert_to('é', 'utf-8'), convert_from('\xc3a9', 'Unicode'), convert_from('abc', ' utf_8!'), convert_to('a '::char(2), 'UTF8'), convert_to(NULL, 'UTF8'), convert_from('a', NULL);
SELECT convert_from('\x61ff', 'UTF8');
SELECT convert_from('\x6100', 'UTF8');
SELECT convert_from('a'::text, 'UTF8');
SELECT encode(sha256(convert_to('é', 'UTF8')), 'hex') = encode(sha256('é'::bytea), 'hex'), convert_from(decode('w6k=', 'base64'), 'UTF8');
