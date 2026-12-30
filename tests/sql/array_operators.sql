-- ARRAY[..] has entries of the type that they have in common, as the values of a CASE do.
CREATE TABLE city (id int PRIMARY KEY, name text, code varchar(3), land char(4), near int[], tags text[], codes varchar(3)[], prices numeric(6, 2)[], big bigint[], grid int[]);
INSERT INTO city VALUES (1, 'Rome', 'a', 'IT', '{1,2}', '{b,c}', '{a,b}', '{1,2.5}', '{1,2}', '{{1,2},{3,4}}'), (2, 'Oslo', NULL, 'NO', '[0:2]={5,6,7}', NULL, '{}', '{NULL}', '{5}', '{}'), (3, NULL, 'c', NULL, NULL, '{c,NULL}', NULL, NULL, NULL, NULL);
SELECT ARRAY[1, 2, 3], ARRAY[1, NULL], ARRAY[NULL], ARRAY['a', NULL, 'b c'], ARRAY[1, 2.5], ARRAY[1, 2.5, 1e3::float8], ARRAY[1::smallint, 2::bigint], ARRAY[1, '2'], ARRAY[true], ARRAY[now()] IS NULL;
SELECT pg_typeof(ARRAY[1, NULL]), pg_typeof(ARRAY[NULL]), pg_typeof(ARRAY['a']), pg_typeof(ARRAY[1, 2.5]), pg_typeof(ARRAY[1::smallint, 2]), pg_typeof(ARRAY['a'::varchar, 'b'::text]), pg_typeof(ARRAY['a'::text, 'b'::varchar]), pg_typeof(ARRAY[land, code]), pg_typeof(ARRAY[id, 5000000000]), pg_typeof(ARRAY[ARRAY[1]]) FROM city WHERE id = 1;
SELECT ARRAY[id, id + 1, NULL], ARRAY[name, 'k'], ARRAY[code, code], ARRAY[land, 'x'], ARRAY[near, ARRAY[id, id]], ARRAY[ARRAY[id], ARRAY[id + 1]] FROM city WHERE id = 1;
SELECT ARRAY[1, 'x'];
SELECT ARRAY[1, true];
SELECT ARRAY[1, 'a'::text];
SELECT ARRAY[id, name] FROM city;
SELECT ARRAY[1, 2, 1 / 0];
SELECT ARRAY[];
SELECT ARRAY[1, 2;
SELECT ARRAY[1, 2,];
SELECT ARRAY 1;
SELECT ARRAY;
SELECT ARRAY[1, 2] AS array, array[1] FROM city LIMIT 1;

-- Arrays in it are the rows of one with one more dimension, and all of them have the same bounds.
SELECT ARRAY[[1, 2], [3, 4]], ARRAY[ARRAY[1, 2], ARRAY[3, 4]], ARRAY[[[1]]], ARRAY[['a', 'b'], ['c', NULL]], ARRAY[ARRAY[1, 2], '{3,4}'], ARRAY['{1,2}', ARRAY[3, 4]], ARRAY[ARRAY[1, 2], ARRAY[1.5, 2]], ARRAY[[1, '2'], ['3', 4]];
SELECT ARRAY['[2:3]={1,2}'::int[], '[2:3]={3,4}'], ARRAY['[2:3]={1,2}'::int[]], ARRAY[NULL::int[], NULL, '{}'], ARRAY[ARRAY[]::int[], ARRAY[]::int[]];
SELECT ARRAY[NULL::int[], '{}'] = '{}', ARRAY(SELECT 1 WHERE false) = '{}', (ARRAY[1, 2])[3:4] = '{}', ARRAY[]::int[] = '{}';
SELECT ARRAY[ARRAY[1], ARRAY[2, 3]];
SELECT ARRAY[ARRAY[1, 2], NULL];
SELECT ARRAY[ARRAY[]::int[], ARRAY[1]];
SELECT ARRAY['[0:1]={1,2}'::int[], '{3,4}'];
SELECT ARRAY[NULL::int[], '{{{{{{1}}}}}}'];
SELECT ARRAY[[1, 2], 3];
SELECT ARRAY[1, [2]];
SELECT ARRAY[ARRAY[1, 2], 3];
SELECT ARRAY[ARRAY[1], ARRAY['a']];
SELECT ARRAY[[], []];

-- A cast of ARRAY[..] is a cast of each entry.
SELECT ARRAY[]::int[], CAST(ARRAY[] AS text[]), ARRAY[[], []]::int[], ARRAY[1, 2]::text[], ARRAY[1, 2.7]::int[], ARRAY['1', NULL]::int[], ARRAY[[1, 2], [3, 4]]::text[], ARRAY['abc', 'de']::varchar(2)[], ARRAY['abc', 'de']::char(3)[], ARRAY['2020-01-01', 'epoch']::date[], ARRAY[1, 0]::bool[], ARRAY[ARRAY[1, 2], '{3,4}']::bigint[], ARRAY[1.555]::numeric(4, 1)[];
SELECT ARRAY['1', 'x']::int[];
SELECT ARRAY['{1,2}', '{3,4}']::int[];
SELECT ARRAY[1, 2]::date[];
SELECT ARRAY[[1]]::int;
SELECT ARRAY[]::int;

-- ARRAY(SELECT ..) has the values of the only column, in the order of the rows.
SELECT ARRAY(SELECT id FROM city ORDER BY id DESC), ARRAY(SELECT id FROM city WHERE false), ARRAY(SELECT name FROM city ORDER BY name), ARRAY(VALUES (1), (2), (NULL)), ARRAY(SELECT 'a'), ARRAY((SELECT 1)), ARRAY(SELECT near FROM city WHERE id = 1), ARRAY(SELECT ARRAY[1, 2] UNION ALL SELECT ARRAY[3, 4]), pg_typeof(ARRAY(SELECT code FROM city));
SELECT id, ARRAY(SELECT other.name FROM city AS other WHERE other.id < city.id ORDER BY 1) FROM city ORDER BY id;
SELECT id FROM city WHERE id = ANY (ARRAY(SELECT id + 1 FROM city)) ORDER BY id;
SELECT ARRAY(SELECT id, name FROM city);
SELECT ARRAY(SELECT * FROM (VALUES (ARRAY[1, 2]), (ARRAY[3])) AS v);
SELECT ARRAY(SELECT * FROM (VALUES (ARRAY[1]), ('{}'), (NULL)) AS v);
SELECT ARRAY(SELECT * FROM (VALUES (ARRAY[1]), (NULL), ('{1,2}')) AS v);
SELECT ARRAY(SELECT NULL::int[]);
SELECT ARRAY(SELECT '{}'::int[]);
SELECT ARRAY(SELECT '{{{{{{1}}}}}}'::int[]);
SELECT ARRAY();

-- One entry, and NULL where there is none
SELECT id, near[1], near[0], near[id], tags[1], grid[2][1], grid[1], codes[2], prices[2], city.near[2], (near)[1], near [2] FROM city ORDER BY id;
SELECT (ARRAY[1, 2, 3])[1], (ARRAY[1, 2, 3])[4], (ARRAY[1, 2, 3])[-1], (ARRAY[1, 2, 3])[NULL], ('{{1,2},{3,4}}'::int[])[2][2], ('{{1,2},{3,4}}'::int[])[2][3], ('{{1,2},{3,4}}'::int[])[1][2][1], ('[-5:-3]={1,2,3}'::int[])[-4], (NULL::int[])[1], (ARRAY(SELECT 7))[1], ((SELECT near FROM city WHERE id = 1))[2], (SELECT near FROM city WHERE id = 1)[2], (CASE WHEN true THEN ARRAY[1] END)[1], (ARRAY[1, 2])[2] + 1, -(ARRAY[1, 2])[2], (ARRAY[1])[2] IS NULL, ('{a}'::char(3)[])[1] || '.';
SELECT near['1'], near[1.5], near[2::bigint], near[id + 1] FROM city WHERE id = 1;
SELECT pg_typeof(near[1]), pg_typeof(near[1:2]), pg_typeof(codes[1]), pg_typeof(prices[1]) FROM city LIMIT 1;
SELECT near[1] AS a, near[1], (tags)[1], near[1:1], city.tags[1], (ARRAY[1])[1], ('{1}'::int[])[1], (tags || tags)[1], ARRAY(SELECT 1) FROM city WHERE id = 1;
SELECT near[1] FROM city GROUP BY near[1] ORDER BY near[1];
SELECT near[2] FROM city GROUP BY near[1];
SELECT id FROM city WHERE near[1] = 6 OR tags[2] IS NULL ORDER BY near[1], id;
SELECT near['x'] FROM city;
SELECT near[name] FROM city;
SELECT near[true] FROM city;
SELECT near[3000000000] FROM city;
SELECT id[1] FROM city;
SELECT ('{1,2}')[1];
SELECT ARRAY[1, 2][1];
SELECT '{1}'[1];
SELECT coalesce(near, '{}')[1] FROM city;
SELECT near[] FROM city;
SELECT near[1, 2] FROM city;
SELECT ('{1}'::int[])[1][1][1][1][1][1][1];

-- A part begins at 1 again. A bound can be left out, and a number without a colon beside a part is its upper bound.
SELECT near[1:2], near[2:], near[:1], near[:], near[1:id], near[id:id][1:1], grid[2:2], grid[1:2][2:2], grid[1:2][2], grid[2][1:1], grid[:][2:] FROM city ORDER BY id;
SELECT (ARRAY[1, 2, 3])[2:9], (ARRAY[1, 2, 3])[-9:1], (ARRAY[1, 2, 3])[4:5], (ARRAY[1, 2, 3])[3:2], (ARRAY[1, 2, 3])[NULL:2], (ARRAY[1, 2, 3])[1:NULL], ('[0:2]={5,6,7}'::int[])[0:1], ('{}'::int[])[1:2], (ARRAY[1, 2, 3])[1][1:2], (ARRAY[1, 2, 3])[-2147483648:2147483647], ('{{{1,2},{3,4}},{{5,6},{7,8}}}'::int[])[2:2][1:2][2:2], ('{{{1,2},{3,4}},{{5,6},{7,8}}}'::int[])[1:1][2:2], (NULL::int[])[1:2];
SELECT (near[1:2])[1], near[1:2][1:1:1] FROM city;
SELECT ('{1}'::int[])[1:1][1:1][1:1][1:1][1:1][1:1][1:1];

-- || puts two arrays together, or an array and one entry. A literal without a type is an array.
SELECT ARRAY[1, 2] || ARRAY[3], ARRAY[1, 2] || 3, 3 || ARRAY[1, 2], ARRAY[1, 2] || NULL, NULL || ARRAY[1, 2], ARRAY[1, 2] || NULL::int, ARRAY[1, 2] || NULL::int[], NULL::int[] || NULL::int[], NULL::int || NULL::int[], ARRAY[1, 2] || '{3,4}', '{}'::int[] || 3, ARRAY[1] || 2 || 3, ARRAY['a'] || 'b'::text || '{c}';
SELECT ARRAY[[1, 2], [3, 4]] || ARRAY[5, 6], ARRAY[5, 6] || ARRAY[[1, 2], [3, 4]], ARRAY[[1, 2]] || ARRAY[[3, 4]], '{}'::int[] || ARRAY[[1, 2]], ARRAY[1] || '{}'::int[], '{}'::int[] || '{}'::int[];
SELECT '[0:1]={1,2}'::int[] || 3, 3 || '[0:1]={1,2}'::int[], '[0:1]={1,2}'::int[] || ARRAY[3], ARRAY[3] || '[0:1]={1,2}'::int[], '{}'::int[] || '[5:5]={1}'::int[], '[5:5][6:6]={{1}}'::int[] || '[6:6]={2}'::int[], '[6:6]={2}'::int[] || '[5:5][6:6]={{1}}'::int[], '[5:5][6:6]={{1}}'::int[] || '[7:7][6:6]={{2}}'::int[];
SELECT near || big, big || near, near || 5000000000, near || 1::smallint, near || 1.5, prices || 1, prices || prices, tags || name, name || tags, codes || tags, tags || code, land || codes FROM city WHERE id = 1;
SELECT pg_typeof(near || big), pg_typeof(near || 1.5), pg_typeof(codes || tags), pg_typeof(tags || codes), pg_typeof(prices || prices), pg_typeof(ARRAY[now()::date] || now()) FROM city LIMIT 1;
SELECT id, near || id, tags || name, big || near FROM city ORDER BY id;
SELECT tags || 'x' FROM city;
SELECT near || tags FROM city;
SELECT near || name FROM city;
SELECT near || true FROM city;
SELECT 'n: '::text || near FROM city;
SELECT ARRAY[[1, 2], [3, 4]] || ARRAY[5];
SELECT ARRAY[[1, 2], [3, 4]] || ARRAY[[1, 2, 3]];
SELECT ARRAY[[[1, 2]]] || ARRAY[1];
SELECT ARRAY[[1, 2], [3, 4]] || 5;
SELECT '[2147483646:2147483646]={1}'::int[] || 3;

-- @>, <@ and && look for equal entries, and a NULL equals nothing.
SELECT ARRAY[1, 2, 3] @> ARRAY[3, 1, 1], ARRAY[1, 2] @> ARRAY[3], ARRAY[1, 2] @> '{}', '{}' <@ '{}'::int[], ARRAY[1, NULL] @> ARRAY[NULL]::int[], ARRAY[1, NULL] @> ARRAY[1], ARRAY[1] <@ ARRAY[1, 2], ARRAY[1, 2] <@ ARRAY[1], ARRAY[1, 2] && ARRAY[2, 3], ARRAY[1, 2] && ARRAY[3], '{}'::int[] && '{}', ARRAY[1, NULL] && ARRAY[NULL, 2], NULL @> ARRAY[1], ARRAY[1] && NULL, ARRAY[[1, 2], [3, 4]] @> ARRAY[4, 1], ARRAY[1.0, 2] @> ARRAY[1.00], ARRAY['a'::char(3)] @> ARRAY['a'::char(1)];
SELECT id FROM city WHERE tags @> '{c}' ORDER BY id;
SELECT id, near && ARRAY[2, 5], '{6}' <@ near, prices @> ARRAY[2.50], codes && '{b}' FROM city ORDER BY id;
SELECT NOT ARRAY[1] @> ARRAY[2], ARRAY[1] || ARRAY[2] @> ARRAY[2], ARRAY[1, 2] @> ARRAY[1] = true;
SELECT near @> big FROM city;
SELECT near @> 1 FROM city;
SELECT 1 <@ near FROM city;
SELECT tags @> codes FROM city;
SELECT tags @> 'c' FROM city;
SELECT 1 && 2;
SELECT '{1}' @> '{1}';

-- A scalar alone cannot tell whether the container is a range or a multirange.
SELECT code <@ '{a}' FROM city;
SELECT '[1,3)' @> 1;
SELECT DATE '2026-01-01' <@ NULL;
PREPARE containment AS SELECT $1 @> 'x'::text;
SELECT 1 @> '[1,3)';
SELECT NULL <@ 1;
SELECT 1 && NULL;
SELECT '[1,3)'::int4range @> 1, '[1,2]'::jsonb @> '1', '{a}' <@ ARRAY['a'];

-- A parameter gets its type from the entries beside it, or from the array.
PREPARE made AS SELECT ARRAY[$1, 1], ARRAY[$2], near[$3], near[$4:$5], near || $6, $7 || near, near @> $8, $9 && tags FROM city WHERE id = 1;
EXECUTE made ('1', 'x', '2', '1', NULL, '{7}', NULL, '{2}', '{x,b}');
EXECUTE made (1, 2, 3, 4, 5, 6, 7, 8, 9);
PREPARE either AS SELECT id FROM city WHERE id = ANY (ARRAY[$1, $2]) OR name IN ($3) OR code = ANY (ARRAY[$4::varchar, $5::varchar]) ORDER BY id;
EXECUTE either ('1', '2', '3', '4', 'c');
PREPARE either AS SELECT id FROM city WHERE id = ANY (ARRAY[$1::int, $2]) OR code = ANY (ARRAY[$3::varchar, $4::varchar]) ORDER BY id;
EXECUTE either ('1', '9', '4', 'c');

-- In defaults, checks and other statements
CREATE TABLE task (id serial PRIMARY KEY, steps text[] NOT NULL DEFAULT ARRAY['open', 'done'], sizes int[] DEFAULT ARRAY[]::int[] CHECK (sizes[1] IS NULL OR sizes[1] > 0), CHECK (NOT steps @> ARRAY['gone']), CHECK (steps[1:1] <> ARRAY['x']));
INSERT INTO task DEFAULT VALUES;
INSERT INTO task (steps, sizes) VALUES (ARRAY['a'], ARRAY[1, 2]), (ARRAY['a', 'b'], ARRAY(SELECT id FROM city ORDER BY id)) RETURNING *;
INSERT INTO task (sizes) VALUES (ARRAY[0]);
INSERT INTO task (steps) VALUES (ARRAY['x', 'gone']);
UPDATE task SET steps = steps || 'end'::text, sizes = 9 || sizes RETURNING *;
UPDATE task SET steps = ARRAY['a', 1] WHERE id = 1;
SELECT steps[1], count(*) FROM task GROUP BY steps[1] HAVING count(*) > 1;

-- An entry and a part of an array have the length of its column. What || gives has none.
CREATE TABLE made AS SELECT codes || codes AS more, codes[1:1] AS part, codes[1] AS one, ARRAY[code, code] AS two, ARRAY(SELECT code FROM city WHERE id = 1) AS found FROM city WHERE id = 1;
INSERT INTO made (more) VALUES ('{abcdef}');
INSERT INTO made (part) VALUES ('{abcdef}');
INSERT INTO made (one) VALUES ('abcdef');
INSERT INTO made (two) VALUES ('{abcdef}');
INSERT INTO made (found) VALUES ('{abcdef}');
SELECT * FROM made;
SELECT coalesce(true, (tags || tags)[1]) FROM city;
SELECT coalesce(true, near[1:1]) FROM city;
