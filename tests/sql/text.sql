-- Text: quotes, order, patterns and characters of several bytes.

-- A quote inside a literal is written twice. A backslash means nothing.
SELECT 'it''s', '', 'back\slash', 'two
lines';
SELECT 'one' || ' ' || 'two', 'number ' || 7, 'truth ' || true;

-- An empty text is a value of its own, and not NULL.
SELECT '' = '', '' IS NULL, length(''), '' || NULL IS NULL;

-- The order is the order of the bytes, so capitals come first and accents last.
CREATE TABLE word (id int, w text);
INSERT INTO word VALUES (1, 'banana'), (2, 'Banana'), (3, 'apple'), (4, 'äpfel'), (5, ''), (6, 'app'), (7, 'app le'),
  (8, '日本'), (9, '𐍈'), (10, '10'), (11, '9');
SELECT id, w FROM word ORDER BY w;
SELECT id FROM word WHERE w >= 'app' AND w < 'apq' ORDER BY id;
SELECT 'a' < 'B', 'a' < 'ab', 'a ' = 'a', '10' < '9';

-- Lengths count characters.
SELECT w, length(w) FROM word WHERE id IN (4, 8, 9) ORDER BY id;
SELECT upper('straße x'), lower('ABC Def');

-- In a pattern, % is any text and _ is any one character.
SELECT 'abc' LIKE 'abc', 'abc' LIKE 'a%', 'abc' LIKE '%c', 'abc' LIKE '%b%', 'abc' LIKE 'b';
SELECT 'abc' LIKE '_b_', 'abc' LIKE '__', 'äbc' LIKE '_bc', '𐍈' LIKE '_', '' LIKE '%', '' LIKE '_';
SELECT 'aab' LIKE '%ab', 'aXbXc' LIKE 'a%b%c', 'mississippi' LIKE '%iss%ip%', 'abc' LIKE '%%%', 'abc' LIKE '%_%_%_%_%';

-- A backslash takes the next character as it is.
SELECT '100%' LIKE '100\%', '1000' LIKE '100\%', 'a_c' LIKE 'a\_c', 'abc' LIKE 'a\_c', 'a\c' LIKE 'a\\c', 'abc' LIKE '\abc';
SELECT 'abcd' LIKE 'abc\';

-- ESCAPE names another character for that, or none.
SELECT 'a%b' LIKE 'a!%b' ESCAPE '!', 'axb' LIKE 'a!%b' ESCAPE '!', 'axb' NOT LIKE 'a!%b' ESCAPE '!', 'A_B' ILIKE 'a!_b' ESCAPE '!', 'A_B' NOT ILIKE 'a!_b' ESCAPE '!';
SELECT 'a\b' LIKE 'a\b' ESCAPE '', 'a\xb' LIKE 'a\%b' ESCAPE '', 'a%b' LIKE 'a\%b' ESCAPE '', 'a%b' LIKE 'a\%b' ESCAPE '\', 'a\b' LIKE 'a\b' ESCAPE '!', 'a\b' LIKE 'a!\b' ESCAPE '!';
SELECT 'a!' LIKE 'a!!' ESCAPE '!', 'é%' LIKE 'éé%' ESCAPE 'é', '%' LIKE '%%' ESCAPE '%', 'x' LIKE '%%' ESCAPE '%', 'AB' ILIKE 'aab' ESCAPE 'a', 'AB' ILIKE 'aab' ESCAPE 'A';
SELECT 'a' LIKE 'a' ESCAPE NULL, NULL LIKE 'a' ESCAPE '!', 'a' LIKE NULL ESCAPE '!', 'a%'::char(4) LIKE 'a!%  '::char(5) ESCAPE '!', 'a%'::char(4) LIKE 'a!%  ' ESCAPE '!'::char(3);
SELECT 'a%' LIKE 'a' || '!%' ESCAPE '!' || '' AND true, 'a%' LIKE 'a!%' ESCAPE '!' = true, NOT 'a%' LIKE 'a!%' ESCAPE '!' IS NULL;
SELECT id FROM word WHERE w LIKE 'app!%' ESCAPE '!' OR w LIKE 'xap%' ESCAPE 'x' ORDER BY id;
SELECT 'a' LIKE 'a!' ESCAPE '!', 'ab' LIKE 'a!' ESCAPE '!';
SELECT 'a' LIKE 'a' ESCAPE 'ab';
SELECT 'x' LIKE 'x' ESCAPE;
SELECT 'x' LIKE 'x' ESCAPE 'a' ESCAPE 'b';
SELECT 5 LIKE '5' ESCAPE '!';
SELECT like_escape('a!%b\', '!'), like_escape('a!', '!'), like_escape('a!\', '!'), like_escape('a%', ''), like_escape('a', NULL);
SELECT like_escape('a', 'ab');
SELECT like_escape(1, 'a');

-- Whoever calls a function with other words than its name sees its schema in the message.
SELECT 'a' NOT LIKE 'a' ESCAPE 1;
SELECT trim(1);
SELECT btrim(1);
SELECT position(1 IN 2);
SELECT extract(year FROM 1);
SELECT extract(year FROM '2024-01-01');
SELECT substring(1 FROM 2);
SELECT substring(1, 2);
SELECT overlay('a' PLACING 1 FROM 1);
SELECT overlay('a', 1, 1);
SELECT overlay('a' FROM 1);
SELECT pg_catalog.overlay('a' PLACING 'b' FROM 1);
SELECT pg_catalog.overlay('abc', 'x', 2), pg_catalog.like_escape('a!%', '!'), pg_catalog.btrim(' a ');

-- LIKE minds capitals, and ILIKE doesn't.
SELECT 'Banana' LIKE 'b%', 'Banana' ILIKE 'b%', 'Banana' NOT LIKE 'b%', 'Banana' NOT ILIKE 'b%';
SELECT id FROM word WHERE w LIKE 'app%' ORDER BY id;
SELECT id FROM word WHERE w ILIKE '%AN%' ORDER BY id;
SELECT NULL LIKE 'a', 'a' LIKE NULL;
SELECT 5 LIKE '5';

-- pg_dump writes signs in place of these words. They bind as || does, and so not quite like the words.
SELECT 'abc' ~~ 'a%', 'abc' !~~ 'a%', 'ABC' ~~* 'a%', 'ABC' !~~* 'a%', 'a%' ~~ like_escape('a!%', '!'), 'abc'::bytea ~~ 'a%'::bytea;
SELECT 'a' || 'b' ~~ 'ab%', 'a' ~~ 'a' || '%', 'a' ~~ 'a' = true, NOT 'a' ~~ 'a', 'b' IN ('b') AND 'a' !~~ 'b';
CREATE TABLE dumped (w text, CONSTRAINT dumped_w_check CHECK (((w ~~ 'a%'::text) AND (w !~~* '%B'::text))));
INSERT INTO dumped VALUES ('abc');
INSERT INTO dumped VALUES ('ab');
SELECT 5 ~~ 'a';
SELECT 'a' ~~ 'a' ~~ 'a';
SELECT 'a' ~~ 'a' ESCAPE '!';

-- Text isn't a number until a cast says so.
SELECT '5'::text + 1;
SELECT '5'::text::int + 1;
SELECT max(w), min(w) FROM word;

-- ascii reads just the first character. Empty text gives zero, which chr refuses.
SELECT ascii(' ABC'), ascii('é😀abc'), ascii('😀'), ascii(''), ascii(NULL::text);
SELECT chr(65), chr(233), chr(128512), chr(NULL::integer);
SELECT ascii(chr(1)), ascii(chr(55295)), ascii(chr(57344)), ascii(chr(1114111));
SELECT chr(-1);
SELECT chr(0);
SELECT chr(55296);
SELECT chr(57343);
SELECT chr(1114112);
SELECT ascii('日本'), ascii('  '::char(2)), ascii(NULL), chr(26085), chr(97::smallint), chr(NULL);
SELECT chr(97::bigint);
