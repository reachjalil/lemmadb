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

-- LIKE minds capitals, and ILIKE doesn't.
SELECT 'Banana' LIKE 'b%', 'Banana' ILIKE 'b%', 'Banana' NOT LIKE 'b%', 'Banana' NOT ILIKE 'b%';
SELECT id FROM word WHERE w LIKE 'app%' ORDER BY id;
SELECT id FROM word WHERE w ILIKE '%AN%' ORDER BY id;
SELECT NULL LIKE 'a', 'a' LIKE NULL;
SELECT 5 LIKE '5';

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
