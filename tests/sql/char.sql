-- char(n) has n characters. What is shorter gets blanks at the end, and they count for little.

CREATE TABLE flight (id int, airport char(3), city character(6), class char, note bpchar, code varchar(3), remark text);
INSERT INTO flight VALUES (1, 'BER', 'Berlin', 'Y', 'a', 'BER', 'a'), (2, 'XY', 'Ulm', 'C', 'a ', 'XY', 'a '), (3, 'xy ', 'Ulm   ', '', 'b  ', 'xy ', 'xy '),
  (4, NULL, NULL, NULL, NULL, NULL, NULL);
SELECT * FROM flight ORDER BY id;
SELECT id, length(airport), octet_length(airport), octet_length(city), octet_length(class), length(note), octet_length(note) FROM flight ORDER BY id;

-- What is cut off at the end has to be blanks, unless a cast in the text asks for it.
INSERT INTO flight (id, airport) VALUES (5, 'Ulm    ') RETURNING airport, octet_length(airport);
INSERT INTO flight (id, airport) VALUES (6, 'Bonn');
INSERT INTO flight (id, airport) VALUES (6, 'Ulm  .');
INSERT INTO flight (id, airport) VALUES (6, 'Bonn'::text);
INSERT INTO flight (id, airport) VALUES (6, 'Bonn'::char(5));
INSERT INTO flight (id, airport) VALUES (6, 1234);
INSERT INTO flight (id, class) VALUES (6, 'Bonn'::char(3));
INSERT INTO flight (id, airport, class) VALUES (6, 'Bonn'::char(3), 'xyz'::char) RETURNING airport, class;
INSERT INTO flight (id, airport, city) VALUES (7, 12, 'äöüß'), (8, true, 'äöüßäöü') RETURNING airport, city;
INSERT INTO flight (id, airport, city) VALUES (7, 12, 'äöüß') RETURNING airport, city, length(city), octet_length(city);
UPDATE flight SET note = city, city = airport WHERE id = 2 RETURNING octet_length(note), octet_length(city);
UPDATE flight SET airport = city WHERE id = 1;
UPDATE flight SET note = note || '  ' WHERE id = 1 RETURNING octet_length(note);
CREATE TABLE standard (a char(3) DEFAULT 'ab', b char(3) DEFAULT 'abcd', c char DEFAULT 'x' CHECK (c <> 'y  '));
INSERT INTO standard (b) VALUES ('x') RETURNING *;
INSERT INTO standard (c) VALUES ('x');
INSERT INTO standard (b, c) VALUES (1, 'y');

-- How many characters: 1 if it doesn't say, and any for bpchar and in front of a literal.
SELECT 'xyz'::char, 'xyz'::character, 'xyz'::char(2), 'xyz'::bpchar, 'xyz'::bpchar(2), char 'xyz', char(2) 'xyz', character 'xyz', bpchar 'xyz';
SELECT 'x'::char(0);
SELECT 'x'::char(-1);
SELECT 'x'::char(10485761);
SELECT octet_length('x'::char(10485760)), length('x'::char(10485760));
SELECT 'x'::char(3, 4);
SELECT 'x'::char();
SELECT 'x'::varchar(-1);
SELECT 'xyz'::char varying(2), 'xyz'::"bpchar", 'xyz'::pg_catalog.bpchar;

-- Beside another char(n) or a varchar, the blanks at the end count for nothing. Beside a text they are gone.
SELECT id FROM flight WHERE airport = 'XY' ORDER BY id;
SELECT id FROM flight WHERE airport = 'XY      ' ORDER BY id;
SELECT id, airport = city, airport = code, airport = remark, note = remark, note = 'a    ', note < 'a' FROM flight ORDER BY id;
SELECT 'a'::char(3) = 'a', 'a'::char(3) = 'a '::text, 'a '::text = 'a'::char(3), 'a'::char(3) = 'a '::varchar, 'a'::char(3) = 'a  '::bpchar, 'a'::char(3) = 'a '::name;
SELECT 'a'::char(3) < E'a\t', 'a'::char(3) < 'a'::text, 'ab'::char(3) BETWEEN 'aa' AND 'ab ', 'a '::char(3) IN ('b', 'a   '), 'a'::char(3) IS DISTINCT FROM 'a '::varchar;
SELECT 'a'::char(3) IN (SELECT 'a '::text), 'a '::varchar IN (SELECT 'a'::char(3)), 'a'::char(3) IN ('a '::text), CASE 'a'::char(3) WHEN 'a '::text THEN 1 WHEN 'a '::varchar THEN 2 END;
SELECT id FROM flight WHERE airport IN ('XY', 'BER ') OR airport > 'x' ORDER BY id;
-- Several values in a list get one type first, and the left side decides which. Columns are compared one by one.
SELECT 'a'::char(3) IN ('a '::text, 'b'::text), 'a '::text IN ('a'::char(3), 'b'::char(3)), 'a '::varchar IN ('a'::char(3), 'b'::char(3)), 'a '::text IN ('a', 'a'::char(3)), 'a'::char(3) NOT IN ('b', 'a '::varchar);
SELECT id, airport IN (remark, 'q'::text), airport IN (remark, code), remark IN (airport, 'xy '), airport IN ('BER '::text, 'xy  '::text, remark) FROM flight ORDER BY id;
SELECT id, 'xy' IN (airport, 'xy '), 'xy' NOT IN ('xy ', remark, airport) FROM flight ORDER BY id;
SELECT 'a'::char(3) = 5;
SELECT 'a'::char(3) + 1;
SELECT -'a'::char(3);

-- They do count for LIKE, but not in its pattern.
SELECT airport LIKE 'XY', airport LIKE 'XY ', airport LIKE 'X%', airport LIKE '___', airport ILIKE 'xy_', airport NOT LIKE '%Y' FROM flight WHERE id = 2;
SELECT 'a'::char(3) LIKE 'a'::char(3), 'a  ' LIKE 'a'::char(3), 'a' LIKE 'a  '::char(3), note LIKE '__' FROM flight WHERE id = 1;

-- Equal values are one group. The first of them is shown with its own blanks.
SELECT note, octet_length(note), count(*) FROM flight GROUP BY note ORDER BY note, 2;
SELECT airport, count(*) FROM flight GROUP BY airport ORDER BY airport;
SELECT DISTINCT airport FROM flight ORDER BY airport DESC;
SELECT max(airport), min(airport), max(note), pg_typeof(max(airport)), octet_length(min(airport)), count(DISTINCT airport), count(DISTINCT note) FROM flight;
SELECT string_agg(airport, '|'), string_agg(city, class) FROM flight WHERE id = 2;
SELECT octet_length(max(x)), octet_length(min(x)), octet_length(max(DISTINCT x)) FROM (VALUES (1, 'a '::bpchar), (2, 'a'), (3, 'a  ')) AS t (n, x);
SELECT sum(airport) FROM flight;
SELECT 'x '::char(3) AS a UNION SELECT 'x'::char(5) UNION ALL SELECT 'x' ORDER BY 1;
SELECT count(*) FROM (SELECT 'x '::char(3) UNION SELECT 'x'::text UNION SELECT 'x '::varchar) AS t;
SELECT octet_length(a) FROM (SELECT 'x '::char(3) AS a INTERSECT SELECT 'x'::char(5)) AS t;
SELECT x.id, y.id FROM flight x JOIN flight y ON x.airport = y.code ORDER BY 1, 2;

-- A value without a column keeps the width of its cast. Functions of a text see it without blanks at the end.
SELECT 'a'::char(3) || 'x', 'x' || 'a'::char(3) || 'x', 'a'::char(3)::text || 'x', 'a'::char(3)::varchar || 'x', 'a '::bpchar || 'x', 'a'::char(3) || 5;
SELECT octet_length('a'::char(3)), octet_length('a'::char(3)::bpchar), octet_length('a'::char(3)::char(5)), octet_length('a  '::char(5)::char(2)), octet_length('a'::char(3)::text), octet_length('a '::text::bpchar),
  octet_length('a '::varchar(5)), octet_length('a '::name), octet_length('a ');
SELECT upper('a'::char(3)) || '|', substr('ab'::char(4), 2) || '|', right('ab'::char(4), 3) || '|', replace('a'::char(3), ' ', 'x'), lpad('a'::char(3), 5, 'x'), strpos('ab'::char(4), ' '), reverse('ab'::char(3));
SELECT concat('a'::char(3), '|'), concat_ws(',', 'a'::char(3), 'b'::bpchar, 'c '::bpchar);
SELECT pg_typeof('a'::char(3)), pg_typeof('a'::bpchar), pg_typeof('a'::char(3) || 'x'), pg_typeof(upper('a'::char(3))), pg_typeof(coalesce('a'::char(3), 'b')), pg_typeof(coalesce('a'::char(3), 'b'::varchar)),
  pg_typeof(coalesce('a'::varchar, 'b'::char(3))), pg_typeof(coalesce('a'::char(3), 'b'::text)), pg_typeof(coalesce('a'::char(3), 'b'::name));
SELECT octet_length(coalesce(NULL, 'a'::char(3), 'b'::char(5))), octet_length(coalesce('a'::char(3), 'b')), octet_length(coalesce(NULL::char(3), 'b')), octet_length(CASE WHEN id = 1 THEN 'a'::char(3) ELSE 'b'::char(5) END) FROM flight WHERE id < 3 ORDER BY id;
SELECT greatest('a'::char(3), 'b'), octet_length(greatest('a'::char(3), 'a'::char(5))), octet_length(least('a '::bpchar, 'a'::bpchar)), nullif('a'::char(3), 'a '), octet_length(nullif('a'::char(3), 'b')),
  octet_length(nullif('a'::char(3), 'b'::text)), octet_length(nullif('a '::text, 'b'::char(3))), octet_length(nullif('a ', 'b'::char(3)));
SELECT 5::char(3) || '|', 12345::char(3), true::char(3), true::bpchar, 1.5::char(5), '2024-02-29'::date::char(4), '\x61'::bytea::char(4), 'ab'::name::char(3), 'ab '::char(5)::name || '|';
SELECT '5'::char(3)::int, ' t'::char(3)::bool, '1.5'::char(5)::numeric, '2024-02-29'::char(12)::date, 'a'::char(4)::bytea;
SELECT 'a'::char(3)::int;

-- A key holds a value once, however many blanks it came with. An index needs to know how many there are.
CREATE TABLE country (code char(2) PRIMARY KEY, short char(5) UNIQUE, name text);
INSERT INTO country VALUES ('DE', 'D', 'Germany'), ('FR', 'F', 'France'), ('X', 'x', 'Nowhere');
INSERT INTO country VALUES ('X ', 'y', 'Somewhere');
INSERT INTO country VALUES ('IT', 'D     ', 'Italy') ON CONFLICT (short) DO UPDATE SET code = excluded.code, name = excluded.name RETURNING *;
SELECT * FROM country WHERE code = 'X    ';
SELECT * FROM country WHERE code >= 'FR' ORDER BY code DESC;
SELECT min(code), max(code) FROM country;
INSERT INTO country VALUES (NULL, 'z');
DELETE FROM country WHERE code = 'x';
DELETE FROM country WHERE short IN ('x', 'F ') RETURNING code;

-- A parameter beside a char(n) is a bpchar, whatever the width.
PREPARE by_code (char(1)) AS SELECT name, octet_length($1) FROM country WHERE code = $1;
EXECUTE by_code ('IT   ');
PREPARE by_short AS SELECT name FROM country WHERE short = $1;
EXECUTE by_short ('D  ');
EXECUTE by_short ('D'::text);
