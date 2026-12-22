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
SELECT count(*) FROM city;
