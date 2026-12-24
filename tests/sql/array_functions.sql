-- How large an array is. A dimension that isn't there has no length and no bounds.
CREATE TABLE city (id int PRIMARY KEY, name text, code varchar(3), near int[], tags text[], codes varchar(3)[], prices numeric(6, 2)[], lands char(3)[], big bigint[], days date[]);
INSERT INTO city VALUES (1, 'Rome', 'a', '{3,1,2,1}', '{b,c}', '{a,b}', '{1,2.5}', '{a,bc}', '{1,2}', '{2026-12-23,NULL}'), (2, 'Oslo', NULL, '[0:2]={5,6,7}', NULL, '{}', '{NULL}', NULL, '{5}', '{}'), (3, NULL, 'c', NULL, '{c,NULL}', NULL, NULL, NULL, NULL, NULL), (4, 'Kyiv', 'd', '{{1,2},{3,4}}', '{}', NULL, NULL, NULL, NULL, NULL);
SELECT id, array_length(near, 1), array_length(near, 2), cardinality(near), array_dims(near), array_ndims(near), array_lower(near, 1), array_upper(near, 1) FROM city ORDER BY id;
SELECT array_length(ARRAY[1, 2, 3], 0), array_length(ARRAY[1], -1), array_length('{}'::int[], 1), array_length(ARRAY[1], NULL), array_length(ARRAY[1, 2], '1'), array_length(ARRAY[1], 2::smallint), array_lower('{}'::int[], 1), array_upper(ARRAY[1], 2), array_lower('[-2:0][3:4]={{1,2},{3,4},{5,6}}'::int[], 2), array_upper('[-2:0][3:4]={{1,2},{3,4},{5,6}}'::int[], 1), array_length('[-2:0][3:4]={{1,2},{3,4},{5,6}}'::int[], 1);
SELECT cardinality('{}'::int[]), cardinality(ARRAY[[1, 2], [3, 4]]), array_ndims('{}'::int[]), array_dims('{}'::int[]), array_dims('[-2:0][3:4]={{1,2},{3,4},{5,6}}'::int[]), array_dims(NULL::int[]), array_ndims(NULL::int[]), cardinality(NULL::int[]), pg_typeof(array_dims(ARRAY[1])), pg_typeof(cardinality(ARRAY[1]));
SELECT id FROM city WHERE cardinality(near) > 3 AND array_length(tags, 1) = 2;
SELECT array_length('{1,2}', 1);
SELECT cardinality(NULL);
SELECT array_length(1, 1);
SELECT array_length(ARRAY[1]);
SELECT array_length(ARRAY[1], 1::bigint);
SELECT array_length(DISTINCT ARRAY[1], 1);
SELECT cardinality('a'::text);
SELECT public.cardinality(ARRAY[1]);

-- Where an entry is, by the subscripts of the array. A NULL is found too.
SELECT id, array_position(near, 1), array_positions(near, 1), array_position(tags, NULL), array_position(tags, 'c'), array_positions(days, NULL), array_position(prices, 2.5), array_position(lands, 'bc') FROM city WHERE id < 4 ORDER BY id;
SELECT array_position(ARRAY[1, 2, 3, 2], 2, 2), array_position(ARRAY[1, 2, 3, 2], 2, 3), array_position(ARRAY[1, 2], 2, 5), array_position(ARRAY[1, 2], 1, -3), array_position('[0:2]={1,2,1}'::int[], 1, 1), array_position(ARRAY[1, 2], 5), array_position('{}'::int[], 1), array_position(NULL::int[], 1, NULL), array_positions(ARRAY[1], 5), array_positions('{}'::int[], 1), array_positions('[0:2]={1,1,3}'::int[], 1), array_position('[-2147483648:-2147483647]={1,2}'::int[], 2), array_positions('[2147483645:2147483646]={2,2}'::int[], 2);
SELECT array_position(ARRAY[1, 2], 2.0), array_position(ARRAY[1.0, 2.50], 2.5), array_position(ARRAY[1, 2], 2::bigint), array_position('{a,b}', 'b'), array_position(NULL, 1), array_positions(ARRAY['a  '::char(3)], 'a'::char(1)), pg_typeof(array_positions(ARRAY['a'], 'a')), pg_typeof(array_position(ARRAY['a'], 'a'));
SELECT array_position(ARRAY[1, 2], 1, NULL);
SELECT array_position(ARRAY[[1, 2]], 1);
SELECT array_position(ARRAY[[1]], 1, NULL);
SELECT array_position(ARRAY[1, 2], NULL, NULL), array_position('{}'::int[], 2, NULL), array_position('{}'::int[], NULL, NULL);
SELECT array_position(ARRAY[1, NULL], NULL, NULL);
SELECT array_position(ARRAY[NULL, 1], 1, NULL);
SELECT array_positions(ARRAY[[1, 2]], 1);
SELECT array_position(ARRAY[1, 2], 'a');
SELECT array_position(ARRAY[1, 2], 'a'::text);
SELECT array_position(ARRAY[1, 2], ARRAY[1]);
SELECT array_position(1, 2);

-- One more entry, or another array. The type of the entries is what both have in common.
SELECT array_append(ARRAY[1, 2], 3), array_append(NULL::int[], 3), array_append(ARRAY[1], NULL), array_prepend(0, ARRAY[1, 2]), array_prepend(1, NULL::int[]), array_prepend(NULL, ARRAY[1]), array_cat(ARRAY[1], ARRAY[2, 3]), array_cat(NULL, ARRAY[1]), array_cat(ARRAY[1], NULL), array_cat(NULL, NULL), array_cat(ARRAY[1, 2], ARRAY[[3, 4]]), array_append(ARRAY[1], 2.5);
SELECT array_prepend(0, '[0:1]={1,2}'::int[]), array_append('[0:1]={1,2}'::int[], 7), array_append(NULL, 1), array_append(NULL, NULL), array_append(NULL, 'a'), array_append('{}'::text[], ''), array_append('{a}'::varchar(3)[], 'bcdef'), array_cat('{1}', ARRAY[2]);
SELECT id, array_append(tags, 'x'), array_append(tags, code), array_append(near, '7'), array_prepend('x', tags), array_cat(tags, '{x}'), array_append(codes, code), array_append(prices, 3) FROM city WHERE id < 4 ORDER BY id;
SELECT pg_typeof(array_append(NULL, 1)), pg_typeof(array_append('{a}'::varchar[], 'b'::text)), pg_typeof(array_append('{a}'::text[], 'b'::varchar)), pg_typeof(array_cat('{a}'::varchar[], '{b}'::text[])), pg_typeof(array_prepend('a'::varchar, '{b}'::text[])), pg_typeof(array_append('{1}'::int[], 2::bigint)), pg_typeof(array_append('{1}'::int2[], 2)), pg_typeof(array_append('{2020-01-01}'::date[], now())), pg_typeof(array_append('{a}'::char(3)[], 'b'::text)), pg_typeof(array_append('{a}'::varchar(3)[], 'b'));
UPDATE city SET tags = array_append(tags, 'new') WHERE id < 4 RETURNING id, tags;
UPDATE city SET tags = array_remove(tags, 'new') WHERE 'new' = ANY (tags) RETURNING id, tags;
SELECT array_append(ARRAY[[1]], 2);
SELECT array_append(ARRAY[1], ARRAY[2]);
SELECT array_append(NULL, ARRAY[1]);
SELECT array_append(1, 2);
SELECT array_append(near, 'x') FROM city;
SELECT array_cat(near, tags) FROM city;
SELECT array_cat(NULL, 1);
SELECT array_append('[2147483646:2147483646]={1}'::int[], 2);

-- Fewer entries, or others
SELECT id, array_remove(near, 1), array_remove(tags, NULL), array_replace(tags, 'c', code), array_replace(tags, NULL, 'none'), array_remove(prices, 2.5), array_replace(lands, 'a', 'z') FROM city WHERE id < 4 ORDER BY id;
SELECT array_remove(ARRAY[1, NULL, 2, NULL], NULL), array_remove(NULL::int[], 1), array_remove('{}'::int[], 1), array_remove(ARRAY[1], 1), array_remove('[0:2]={1,2,3}'::int[], 2), array_remove('[0:2]={1,2,3}'::int[], 9), array_remove(ARRAY[1, 2], 2.0), array_remove(NULL, NULL), array_remove('{1,2}', 1);
SELECT array_replace(ARRAY[1, 2, 3, 2], 2, 9), array_replace(ARRAY[1, NULL], NULL, 0), array_replace(ARRAY[1, 2], 1, NULL), array_replace(NULL::int[], 1, 2), array_replace(ARRAY[[1, 2], [2, 3]], 2, 5), array_replace('[0:1]={1,2}'::int[], 1, 7), array_replace('{}'::int[], 1, 2), array_replace(ARRAY[1, 2], 1, 1.5), array_replace(ARRAY[1.0, 2.50], 2.5, 3.000), array_replace(ARRAY[1, 2], 7, NULL);
SELECT array_remove(ARRAY[[1, 2], [3, 4]], 9);
SELECT array_replace(ARRAY[1], 1);
SELECT array_replace(ARRAY[1], 'a'::text, 2);

-- An array as a text, and back
SELECT id, array_to_string(near, ','), array_to_string(tags, ', ', '-'), array_to_string(near, name), array_to_string(prices, ' '), array_to_string(lands, '|'), array_to_string(days, ' ', 'never') FROM city ORDER BY id;
SELECT array_to_string(ARRAY[1, NULL, 3], ','), array_to_string(ARRAY[1, NULL, 3], ',', '*'), array_to_string(ARRAY[1, NULL, 3], NULL), array_to_string(ARRAY[1, NULL, 3], ',', NULL), array_to_string('{}'::int[], ','), array_to_string(NULL::int[], ','), array_to_string(ARRAY[[1, 2], [3, 4]], ','), array_to_string(ARRAY['a,b', 'c"d'], ','), array_to_string(ARRAY[true, false], ' '), array_to_string(ARRAY[1.50, 2], ', '), array_to_string(ARRAY['a', NULL, ''], ',', ''), array_to_string(ARRAY[NULL, NULL]::text[], ',', '-'), array_to_string(ARRAY[NULL, 'a'], ','), array_to_string('{a,b}'::name[], '');
SELECT array_to_string(ARRAY[1.5::float8, 1e30], ' '), array_to_string('{"\\x01"}'::bytea[], ','), array_to_string(ARRAY['2026-12-23 10:00'::timestamp], ','), concat('n: ', ARRAY[1, 2]), concat_ws(',', ARRAY[1, 2], 'a'), format('%s', ARRAY['a', NULL]);
SELECT string_to_array('a,b,c', ','), string_to_array('a,b,c', ',', 'b'), string_to_array('', ','), string_to_array('abc', NULL), string_to_array('abc', ''), string_to_array(NULL, ','), string_to_array('a,,b', ',', ''), string_to_array('aXXbXXc', 'XX'), string_to_array('a,b', ',', NULL), string_to_array('abc', '', 'abc'), string_to_array(',', ','), string_to_array('', ''), string_to_array('', NULL), string_to_array('äöü', NULL, 'ö'), string_to_array('', ',', '');
SELECT string_to_array(name, 'o'), pg_typeof(string_to_array(code, ',')), string_to_array(code, ','), string_to_array('a b  ', ' '), (string_to_array('x y z', ' '))[2], string_to_array('1,2', ',')::int[], 'b' = ANY (string_to_array('a,b', ',')) FROM city WHERE id = 1;
SELECT array_to_string(ARRAY[1], 2);
SELECT array_to_string('{1}', ',');
SELECT array_to_string(ARRAY[1]);
SELECT string_to_array(1, ',');
SELECT string_to_array('a,b', 1);

-- Many equal entries
SELECT array_fill(7, ARRAY[3]), array_fill(7, ARRAY[2, 2]), array_fill(7, ARRAY[2], ARRAY[0]), array_fill(NULL::int, ARRAY[2]), array_fill(7, '{}'), array_fill(7, ARRAY[0]), array_fill(7, ARRAY[2, 0]), array_fill('x'::text, ARRAY[2]), array_fill(7, '[0:0]={3}'::int[]), array_fill(7, '{}', '{}'), array_fill(1.50, ARRAY[2]), array_fill('ab'::varchar(2), ARRAY[1, 1], ARRAY[-1, 5]);
SELECT array_fill(id, ARRAY[id, 1]), pg_typeof(array_fill(code, ARRAY[1])) FROM city WHERE id < 3 ORDER BY id;
SELECT array_fill(7, NULL);
SELECT array_fill(7, ARRAY[2], NULL);
SELECT array_fill(7, ARRAY[NULL]::int[]);
SELECT array_fill(7, ARRAY[2], ARRAY[NULL]::int[]);
SELECT array_fill(7, ARRAY[1, 1], ARRAY[NULL]::int[]);
SELECT array_fill(7, ARRAY[[1, 2]]);
SELECT array_fill(7, ARRAY[2], ARRAY[[1]]);
SELECT array_fill(7, ARRAY[2], ARRAY[1, 2]);
SELECT array_fill(7, '{}', ARRAY[1]);
SELECT array_fill(7, ARRAY[1, 1, 1, 1, 1, 1, 1]);
SELECT array_fill(7, ARRAY[2], ARRAY[2147483646]);
SELECT array_fill('x', ARRAY[2]);
SELECT array_fill(ARRAY[1], ARRAY[2]);
SELECT array_fill(7, 2);

-- The words in front of a call stay names elsewhere.
SELECT cardinality, array_length FROM (SELECT 1 AS cardinality, 2 AS array_length) AS t;
CREATE TABLE sized (tags text[] DEFAULT string_to_array('a,b', ',') CHECK (cardinality(tags) < 3));
INSERT INTO sized VALUES (DEFAULT) RETURNING tags;
INSERT INTO sized VALUES ('{a,b,c}');

-- Nothing compares a json.
SELECT '{1}'::json[] && '{1}'::json[];
SELECT '{1}'::json[] @> '{1}'::json[];
SELECT array_position('{1}'::json[], '1'::json);
SELECT array_positions('{1}'::json[], '1'::json);
SELECT array_remove('{1}'::json[], '1'::json);
SELECT array_replace('{1}'::json[], '1'::json, '2'::json);
