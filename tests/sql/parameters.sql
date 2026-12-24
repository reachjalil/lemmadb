-- Parameters, through the part of the protocol that drivers use. psql's \bind gives their values as text.

CREATE TABLE city (id int PRIMARY KEY, name text, people bigint, area double precision, founded date, capital boolean);
INSERT INTO city VALUES ($1, $2, $3, $4, $5, $6) \bind 1 Oslo 717710 454.12 1040-01-01 true \g
INSERT INTO city VALUES ($1, $2, $3, $4, $5, $6) RETURNING * \bind 2 Cork 224004 187 0606-01-01 f \g
INSERT INTO city (id, name) VALUES ($1, $2), ($1 + 1, upper($2)) \bind 3 Bonn \g

-- A parameter takes its type from what stands beside it.
SELECT id, name FROM city WHERE people > $1 AND capital = $2 \bind 1000 yes \g
SELECT id FROM city WHERE name = $1 OR founded < $2 ORDER BY id \bind Bonn 1000-01-01 \g
SELECT id FROM city WHERE id IN ($1, $2) ORDER BY id LIMIT $3 \bind 3 1 1 \g
UPDATE city SET people = people + $1 WHERE id = $2 RETURNING people \bind -10 1 \g
SELECT $1::int + 1, $2::text || '!', $3::date - 1 \bind 41 hey 2024-01-01 \g
SELECT count(*) FROM city WHERE name LIKE $1 \bind %o% \g
DELETE FROM city WHERE id = $1 RETURNING name \bind 4 \g

-- The first of two comparisons gives it one, and in the second it is compared with something of another type.
CREATE TABLE stay (first date, until timestamptz, small int, big bigint);
INSERT INTO stay VALUES ('2024-01-01', '2024-01-03 00:00+00', 1, 5);
SELECT count(*) FROM stay WHERE $1 BETWEEN first AND until \bind 2024-01-02 \g
SELECT count(*) FROM stay WHERE $1 NOT BETWEEN small AND big \bind 6 \g
SELECT count(*) FROM stay WHERE $1 BETWEEN 1 AND $2 \bind 3 5 \g
SELECT count(*) FROM stay WHERE $1 BETWEEN small AND 'x'::text \bind 3 \g

-- One with no type around it is text.
SELECT $1 AS it, $1 = 'x' AS same \bind x \g

-- Values that don't fit.
SELECT id FROM city WHERE id = $1 \bind one \g
SELECT id FROM city WHERE id = $1 \bind 3000000000 \g
SELECT 10 / $1 \bind 0 \g
INSERT INTO city (id) VALUES ($1) \bind 1 \g

-- One value too few, and one too many.
SELECT $1::int, $2::int \bind 1 \g
SELECT $1::int \bind 1 2 \g

-- A parameter has one type, and something has to settle it.
SELECT id FROM city WHERE id = $1 OR name = $1 \bind 1 \g
SELECT $1 IS NULL \bind 1 \g
SELECT concat('a', $1) \bind 1 \g
SELECT concat_ws($1, 'a', 'b') \bind '; ' \g
SELECT concat_ws($1, 'a', $2) \bind '; ' 1 \g
SELECT count($1) FROM city \bind 1 \g
SELECT count(*) FROM city;

-- For two columns of different types it settles on neither, and nothing is written. A value may stand for two of one type.
CREATE TABLE orders (id int PRIMARY KEY, price double precision, priority int, code varchar(4), note text, day date, at timestamp);
INSERT INTO orders VALUES (1, 9.5, 3);
UPDATE orders SET price = $1, priority = $1 WHERE id = 1 \bind 1.5 \g
UPDATE orders SET code = $1, note = $1 WHERE id = 1 \bind abcdefgh \g
UPDATE orders SET day = $1, at = $1 WHERE id = 1 \bind '2024-02-29 12:00' \g
INSERT INTO orders (price, id) VALUES ($1, $1) \bind 2.5 \g
INSERT INTO orders (id, price) VALUES (2, 1), ($1, $1) \bind 2.5 \g
INSERT INTO orders (id, price) VALUES (1, 1) ON CONFLICT (id) DO UPDATE SET price = $1, priority = $1 \bind 2.5 \g
UPDATE orders SET price = $1 + 1, priority = $1 WHERE id = $1 \bind 1 \g
UPDATE orders SET price = $1 WHERE id = $1 \bind 1 \g
UPDATE orders SET priority = $1::float8, price = $1 WHERE id = 1 \bind 1.5 \g
INSERT INTO orders (id, priority) VALUES ($1, $1), (3, $2) \bind 2 3 \g
SELECT * FROM orders ORDER BY id;

-- What the rest of a query says about it comes before the select list makes a text of it.
SELECT $1, $1::int \bind 1 \g
SELECT $1, $1 = 'a' \bind a \g
SELECT $1 FROM orders WHERE id = $1 \bind 1 \g
SELECT $1 FROM orders LIMIT $1 \bind 1 \g
SELECT DISTINCT $1 FROM orders LIMIT $1 \bind 1 \g
SELECT DISTINCT $1 FROM orders WHERE note = $1 \bind 1 \g
SELECT $1 FROM orders WHERE note IS NULL ORDER BY $1 \bind a \g
SELECT (SELECT $1), $1::int \bind 1 \g
SELECT $1 AS it FROM orders GROUP BY it LIMIT $1 \bind 1 \g
DELETE FROM orders WHERE id = 1 RETURNING $1, $1::int \bind 1 \g
SELECT count(*) FROM orders WHERE price BETWEEN $1 AND $1 + 1 \bind 1 \g
SELECT count(*) FROM orders WHERE id BETWEEN $1 AND $1 + 1.5 \bind 1 \g
SELECT trunc($1) \bind 1.5 \g

-- In a list, values that name no column have one type together with the left side. A column is compared by itself.
CREATE TABLE tag (id int PRIMARY KEY, big bigint, name varchar(5), note text);
INSERT INTO tag VALUES (1, 1, 'a', 'x'), (2, 5000000000, 'b', 'b'), (3, 4, NULL, 'c');
SELECT id FROM tag WHERE name IN ($1, $2) ORDER BY id \bind a b \g
SELECT id FROM tag WHERE name NOT IN ($1, 'c') \bind a \g
SELECT id FROM tag WHERE name IN ($1, note) ORDER BY id \bind a \g
SELECT id FROM tag WHERE name IN ($1, $2) \bind abcdefg 'b ' \g
SELECT id FROM tag WHERE id IN ($1, big) ORDER BY id \bind 3 \g
SELECT id FROM tag WHERE id IN ($1, big) \bind 5000000000 \g
SELECT id FROM tag WHERE id IN ($1, 5000000000) \bind 5000000000 \g
-- Two or more values give a parameter in front its type, and then it is compared with the column as that.
SELECT id FROM tag WHERE $1 IN (1, 2, big) ORDER BY id \bind 4 \g
SELECT id FROM tag WHERE $1 IN (big, 1) \bind 3 \g
-- Each array of a list is compared by itself.
SELECT '{a,b}'::varchar[] IN ($1, $2) \bind '{b}' '{a,b}' \g
SELECT $1 IN (ARRAY[1, 2], $2) \bind '{1,2}' '{3}' \g
PREPARE beside AS SELECT id FROM tag WHERE id NOT IN ($1, big);
EXECUTE beside(3);
EXECUTE beside(5000000000);
-- To a function in FROM the columns on its left are such columns too, and to a subquery they are values.
PREPARE on_the_left AS SELECT id, v FROM tag, coalesce(id IN ($1, big)) AS t (v) ORDER BY id;
EXECUTE on_the_left(3);
EXECUTE on_the_left(5000000000);
PREPARE around AS SELECT id, (SELECT id IN ($1, big)) AS v FROM tag ORDER BY id;
EXECUTE around(5000000000);

-- What takes any type settles none, and then no later place can. A cast does it right there.
SELECT id FROM city WHERE $1 IS NULL OR id = $1 \bind 1 \g
SELECT id FROM city WHERE id = $1 OR $1 IS NULL \bind 1 \g
SELECT id FROM city WHERE $1::int IS NULL OR id = $1 \bind 1 \g
