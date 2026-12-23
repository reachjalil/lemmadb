-- array_agg makes an array of the values in a group. It keeps NULLs, and gives NULL if there are no rows.
CREATE TABLE sale (id int PRIMARY KEY, shop text, amount numeric, code char(3), tags text[], price numeric(6, 2), at date);
INSERT INTO sale VALUES
    (1, 'north', 5, 'a', '{x,y}', 1.5, '2026-01-01'),
    (2, 'north', 5.0, 'b', '{x,z}', 1.5, NULL),
    (3, 'south', NULL, 'a', NULL, NULL, '2026-01-03'),
    (4, 'south', 1.5, NULL, '{x,y}', 20, '2026-01-01'),
    (5, 'south', 1.50, 'c', '{}', 20, NULL),
    (6, NULL, NULL, 'c', '{x}', 0.1, '2026-01-02');
SELECT array_agg(id ORDER BY id) FROM sale;
SELECT array_agg(id ORDER BY id DESC), array_agg(shop ORDER BY id), array_agg(amount ORDER BY id) FROM sale;
SELECT shop, array_agg(id ORDER BY id), array_agg(amount ORDER BY id DESC), count(*) FROM sale GROUP BY shop ORDER BY shop;
SELECT array_agg(id) FROM sale WHERE id > 9;
SELECT array_agg(id ORDER BY id) FROM sale WHERE id > 9 GROUP BY shop;
SELECT array_agg(id) IS NULL, coalesce(array_agg(id), '{}') FROM sale WHERE false;
SELECT array_agg(1) FROM sale;
SELECT array_agg(NULL::int) FROM sale;
-- ORDER BY with a key that is NULL
SELECT array_agg(id ORDER BY amount, id), array_agg(id ORDER BY amount DESC, id) FROM sale;
SELECT array_agg(id ORDER BY amount NULLS FIRST, id), array_agg(id ORDER BY amount DESC NULLS LAST, id DESC) FROM sale;
SELECT array_agg(amount ORDER BY amount NULLS FIRST, id DESC), array_agg(amount ORDER BY amount DESC, id) FROM sale;
SELECT array_agg(at ORDER BY shop DESC NULLS LAST, at NULLS FIRST, id) FROM sale;
-- DISTINCT sorts the values, with NULL as the last one.
SELECT array_agg(DISTINCT shop), array_agg(DISTINCT code), array_agg(DISTINCT at), array_agg(DISTINCT price) FROM sale;
SELECT array_agg(DISTINCT amount)::float8[], array_agg(DISTINCT amount ORDER BY amount DESC)::float8[] FROM sale;
SELECT array_agg(DISTINCT shop ORDER BY shop DESC), array_agg(DISTINCT shop ORDER BY shop NULLS FIRST) FROM sale;
SELECT array_agg(DISTINCT id % 3), array_agg(DISTINCT id % 3 ORDER BY id % 3 DESC) FROM sale;
SELECT array_agg(DISTINCT tags) FROM sale WHERE id IN (1, 2, 4);
SELECT array_agg(DISTINCT a) FROM (VALUES ('b '::char(4)), (E'b\tc'), ('a'), ('b'), (NULL), ('a')) AS v (a);
SELECT array_agg(DISTINCT a) FROM (VALUES ('b '), (E'b\tc'), ('a'), ('b'), (NULL), ('a')) AS v (a);
SELECT array_agg(DISTINCT a = 1) FROM (VALUES (2), (1), (NULL), (1)) AS v (a);
SELECT array_agg(DISTINCT shop ORDER BY id) FROM sale;
-- FILTER leaves rows out, and a NULL that it doesn't leave out stays.
SELECT array_agg(amount ORDER BY id) FILTER (WHERE id > 2), array_agg(amount ORDER BY id) FROM sale;
SELECT array_agg(amount ORDER BY id) FILTER (WHERE amount IS NULL) FROM sale;
SELECT array_agg(amount ORDER BY id) FILTER (WHERE amount > 2) FROM sale;
SELECT array_agg(amount ORDER BY id) FILTER (WHERE false), array_agg(amount ORDER BY id) FILTER (WHERE NULL) FROM sale;
SELECT array_agg(id ORDER BY amount, id) FILTER (WHERE id > 1), array_agg(id ORDER BY amount DESC, id) FILTER (WHERE id < 6) FROM sale;
SELECT array_agg(id ORDER BY amount NULLS FIRST, id DESC) FILTER (WHERE shop IS NOT NULL) FROM sale;
SELECT array_agg(DISTINCT shop) FILTER (WHERE id > 3), array_agg(DISTINCT shop) FILTER (WHERE id < 5) FROM sale;
SELECT array_agg(DISTINCT shop ORDER BY shop DESC) FILTER (WHERE id <> 1), array_agg(DISTINCT code) FILTER (WHERE id < 5) FROM sale;
SELECT array_agg(tags ORDER BY id) FILTER (WHERE id < 3), array_agg(DISTINCT tags) FILTER (WHERE id IN (1, 2, 4)) FROM sale;
SELECT shop, array_agg(amount ORDER BY id) FILTER (WHERE id <> 3) AS some, array_agg(1 / (id - 3) ORDER BY id) FILTER (WHERE id <> 3) AS parts
    FROM sale GROUP BY shop ORDER BY shop;
SELECT array_agg(amount ORDER BY id) FILTER (WHERE id < 3), count(*) FILTER (WHERE id < 3), string_agg(code, '' ORDER BY id) FILTER (WHERE id < 3) FROM sale;
-- Arrays become the rows of one with a dimension more.
SELECT array_agg(tags ORDER BY id) FROM sale WHERE id < 3;
SELECT array_agg(ARRAY[id, id * 2] ORDER BY id) FROM sale;
SELECT array_agg(ARRAY[amount, price] ORDER BY id) FROM sale;
SELECT array_agg(ARRAY[amount] ORDER BY id) = array_agg(ARRAY[id::numeric] ORDER BY id) AS other,
    array_agg(ARRAY[amount] ORDER BY id) = array_agg(ARRAY[amount] ORDER BY id DESC) AS same FROM sale WHERE id < 3;
SELECT array_agg(ARRAY[ARRAY[id], ARRAY[0]] ORDER BY id), array_ndims(array_agg(ARRAY[ARRAY[id], ARRAY[0]])) FROM sale WHERE id < 3;
SELECT array_agg(a) FROM (VALUES ('[0:1]={1,2}'::int[]), ('[0:1]={3,4}')) AS v (a);
SELECT array_agg(tags ORDER BY id) FROM sale;
SELECT array_agg(tags ORDER BY id) FROM sale WHERE id IN (1, 6);
SELECT array_agg(tags ORDER BY id) FROM sale WHERE id IN (3, 5);
SELECT array_agg(tags ORDER BY id) FROM sale WHERE id = 5;
SELECT array_agg(tags ORDER BY id) FILTER (WHERE tags <> '{}') FROM sale WHERE id IN (1, 3, 4, 5);
SELECT array_agg(tags ORDER BY id) FILTER (WHERE id <> 3) FROM sale WHERE id IN (1, 3, 4);
-- The type of the result has no length.
SELECT pg_typeof(array_agg(price)), pg_typeof(array_agg(code)), pg_typeof(array_agg(shop::varchar(9))), pg_typeof(array_agg(ARRAY[price])) FROM sale;
SELECT array_agg(price ORDER BY id), array_agg(code ORDER BY id) FROM sale;
SELECT array_agg(price ORDER BY id) FILTER (WHERE id > 1), array_agg(code ORDER BY id) FILTER (WHERE id > 1) FROM sale;
SELECT array_agg('a'::name), array_agg('\x00ff'::bytea), array_agg(true), array_agg('2026-01-01 10:00'::timestamp(0)), array_agg(1.5::real) FROM sale WHERE id = 1;
-- In other expressions, and together with others
SELECT array_length(array_agg(id), 1), (array_agg(id ORDER BY id))[2], 3 = ANY (array_agg(id)), array_agg(id ORDER BY id) || 7 FROM sale;
SELECT array_to_string(array_agg(shop ORDER BY id), ', ', '?') FROM sale;
SELECT shop FROM sale GROUP BY shop HAVING array_agg(id) @> '{4}';
SELECT shop, array_agg(id ORDER BY id) AS ids FROM sale GROUP BY shop ORDER BY ids DESC;
SELECT array_agg(x ORDER BY x) FROM unnest('{3,1,2}'::int[]) AS x;
SELECT id, (SELECT array_agg(x ORDER BY x DESC) FROM unnest(tags) AS x) FROM sale ORDER BY id;
SELECT id, (SELECT array_agg(x || sale.id ORDER BY x) FROM unnest(tags) AS x) FROM sale ORDER BY id;
SELECT array_agg(id ORDER BY id) = ARRAY(SELECT id FROM sale ORDER BY id) FROM sale;
SELECT array_agg(DISTINCT id) = array_agg(id ORDER BY id), array_agg(ALL id ORDER BY id) FROM sale;
SELECT array_agg(s.ids ORDER BY s.ids) FROM (SELECT array_agg(id ORDER BY id) AS ids FROM sale WHERE id < 5 GROUP BY shop) AS s;
CREATE TABLE both_of AS SELECT shop, array_agg(id ORDER BY id) AS ids, array_agg(price ORDER BY id) AS prices FROM sale GROUP BY shop;
SELECT * FROM both_of ORDER BY shop;
PREPARE ids (int[]) AS SELECT array_agg(name ORDER BY name) FROM (SELECT shop AS name FROM sale WHERE id = ANY ($1)) AS s;
EXECUTE ids ('{1,3}');
-- What PostgreSQL refuses
SELECT array_agg(NULL) FROM sale;
SELECT array_agg('a') FROM sale;
SELECT array_agg(*) FROM sale;
SELECT array_agg() FROM sale;
SELECT array_agg(id, id) FROM sale;
SELECT array_agg(array_agg(id)) FROM sale;
SELECT id FROM sale WHERE array_agg(id) IS NULL;
SELECT public.array_agg(id) FROM sale;
SELECT pg_catalog.array_agg(id ORDER BY id) FROM sale;
