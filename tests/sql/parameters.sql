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

-- What takes any type settles none, and then no later place can. A cast does it right there.
SELECT id FROM city WHERE $1 IS NULL OR id = $1 \bind 1 \g
SELECT id FROM city WHERE id = $1 OR $1 IS NULL \bind 1 \g
SELECT id FROM city WHERE $1::int IS NULL OR id = $1 \bind 1 \g
