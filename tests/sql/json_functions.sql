-- Functions that make JSON out of other values and of rows
\pset null '(null)'
SET TIME ZONE 'America/New_York';
CREATE TABLE person (id integer PRIMARY KEY, name text, tags text[], born date, seen timestamptz, extra jsonb, raw json);
INSERT INTO person VALUES
    (1, 'Ada', '{x,"y z"}', '1815-12-10', '2026-12-23 14:30:00.5+00', '{"b": 1, "a": 2.50}', '{"b":1,  "a":2}'),
    (2, NULL, NULL, NULL, NULL, NULL, NULL),
    (3, E'Zoë "Z"\n', '{}', 'infinity', '-infinity', 'null', 'null');
CREATE TABLE post (id integer PRIMARY KEY, person_id integer, title text);
INSERT INTO post VALUES (10, 1, 'first'), (11, 1, NULL), (12, 3, 'third');

-- One value of each type
SELECT to_json(1::smallint), to_json(2147483648), to_json(1.50), to_json(-0.5::real), to_json(1e300::float8), to_json(true);
SELECT to_json('NaN'::numeric), to_json('-Infinity'::float8), to_json('Infinity'::real), to_jsonb('NaN'::float8);
SELECT to_json('a"b\c'::text), to_json(E'\t\x01é'::text), to_json('ab'::char(4)), to_json('ab '::varchar(4)), to_json('x'::name);
SELECT to_json('\x01ff'::bytea), to_json('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid), to_json(1::oid);
SELECT to_json('2026-12-23'::date), to_json('0044-03-15 BC'::date), to_json('infinity'::date);
SELECT to_json('2026-12-23 14:30:00.5'::timestamp), to_json('0044-03-15 12:00 BC'::timestamp), to_json('infinity'::timestamp);
SELECT to_json('2026-12-23 14:30:00+00'::timestamptz), to_json('1800-01-01 12:00+00'::timestamptz), to_json('-infinity'::timestamptz);
SET TIME ZONE 'Asia/Kolkata';
SELECT to_json('2026-12-23 14:30:00+00'::timestamptz), to_jsonb('0044-03-15 12:00+00 BC'::timestamptz);
SET TIME ZONE 'America/New_York';
SELECT to_json('1 day 02:03:04'::interval), to_jsonb('-1 mon'::interval);
SET IntervalStyle = 'iso_8601';
SELECT to_json('1 day 02:03:04'::interval), json_build_array('1 day'::interval);
RESET IntervalStyle;
SELECT to_json('{1,2,NULL}'::int[]), to_json('{{1,2},{3,4}}'::int[]), to_json('{}'::int[]), to_json('{{{t}},{{f}}}'::bool[]);
SELECT to_json('{a,"b c",NULL,"NULL"}'::text[]), to_json('[0:1]={1.0,2}'::numeric[]), to_json(ARRAY['2026-12-23 14:30+00'::timestamptz]);
SELECT to_json(ARRAY['{"a":1,  "b":2}'::json, 'null']), to_jsonb(ARRAY['{"b":1,  "a":2}'::jsonb, NULL]);
SELECT array_to_json('{1,2}'::int[]), array_to_json('{{a,b c},{d,NULL}}'::text[]), array_to_json(NULL::int[]);
SELECT array_to_json(1);
SELECT to_json('{"b":1,  "a":2}'::json), to_json('{"b":1,  "a":2}'::jsonb), to_jsonb('{"b":1,  "a":2}'::json), to_jsonb('[1.50]'::jsonb);
SELECT to_json(NULL::text), to_jsonb(NULL::int), to_json(1 + 1), to_json(1) IS NULL;
SELECT to_json('x');
SELECT to_jsonb(NULL);
SELECT to_json();
SELECT to_json(1, 2);
SELECT to_jsonb('"\ud800"'::json);

-- Arrays and objects of any values
SELECT json_build_array(), jsonb_build_array(), json_build_object(), jsonb_build_object();
SELECT json_build_array(1, 'a', NULL, 1.50, true, '{1,2}'::int[], '{"b":1,  "a":2}'::json, '{"b":1,  "a":2}'::jsonb);
SELECT jsonb_build_array(1, 'a', NULL, 1.50, true, '{1,2}'::int[], '{"b":1,  "a":2}'::json, '{"b":1,  "a":2}'::jsonb);
SELECT json_build_object('a', 1, 'b', 'x', 'a', NULL), jsonb_build_object('a', 1, 'b', 'x', 'a', NULL);
SELECT json_build_object(1, 2, true, 3, 1.50, 4, '2026-12-23'::date, 5, 'a"b', 6), jsonb_build_object('2026-12-23 14:30+00'::timestamptz, 1);
SELECT json_build_object('id', id, 'name', name, 'in', json_build_array(tags, born)) FROM person ORDER BY id;
SELECT jsonb_build_object('id', id, 'name', name) || '{"id": 0}', jsonb_build_object('a', id) ->> 'a', jsonb_build_object('a', id) = '{"a": 1}' FROM person ORDER BY id;
SELECT json_build_object('a');
SELECT jsonb_build_object('a', 1, 'b');
SELECT json_build_object(NULL, 1);
SELECT jsonb_build_object('a', 1, NULL, 2);
SELECT json_build_object(name, 1) FROM person ORDER BY id;
SELECT json_build_object('{1}'::int[], 1);
SELECT jsonb_build_object('{}'::jsonb, 1);
SELECT json_build_object(id, name) FROM person WHERE id > 9;

-- Whole rows
SELECT row_to_json(person) FROM person ORDER BY id;
SELECT to_json(p), to_jsonb(p) FROM person p WHERE id = 1;
SELECT row_to_json(p, true) FROM person p WHERE id < 3 ORDER BY id;
SELECT row_to_json(p, false) FROM post p WHERE id = 10;
SELECT row_to_json(x) FROM (SELECT id, title AS "the title", id AS id FROM post) x ORDER BY id;
SELECT to_jsonb(p) - 'extra' - 'raw' FROM person p WHERE to_jsonb(p) ->> 'name' = 'Ada';
SELECT json_build_object('post', p, 'n', 1), json_build_array(p, 1) FROM post p ORDER BY id;
SELECT row_to_json(v) FROM (VALUES (1, 'a'), (2, NULL)) v;
SELECT row_to_json(v) FROM (VALUES (1, 'a'), (2, NULL)) v (one, "Two");
WITH w AS (SELECT 1 AS a, NULL AS b) SELECT to_json(w) FROM w;
SELECT p.id, (SELECT row_to_json(x) FROM (SELECT p.name, count(*) FROM post WHERE person_id = p.id) x) FROM person p ORDER BY id;
SELECT p.id, (SELECT to_json(p) ->> 'name') FROM person p ORDER BY id;
SELECT to_json(j) FROM (post a JOIN post b USING (id)) j ORDER BY id;
INSERT INTO post VALUES (13, 2, 'new') RETURNING to_json(post);
UPDATE post SET title = 'newer' WHERE id = 13 RETURNING row_to_json(post);
DELETE FROM post p WHERE id = 13 RETURNING to_jsonb(p);
-- An outer join has no row for some
SELECT p.id, row_to_json(o) FROM person p LEFT JOIN post o ON o.person_id = p.id ORDER BY p.id, o.id;
SELECT to_json(p) IS NULL, o.id FROM person p RIGHT JOIN post o ON o.person_id = p.id AND o.id > 10 ORDER BY o.id;
SELECT to_json(p) IS NULL, to_json(o) IS NULL FROM person p FULL JOIN post o ON o.id = p.id ORDER BY p.id, o.id;
SELECT to_json(p) IS NULL, row_to_json(o) IS NULL FROM person p LEFT JOIN (post o JOIN post q ON q.id = o.id) ON o.person_id = p.id ORDER BY p.id, o.id;
-- A column with that name comes first
SELECT to_json(name) FROM (SELECT 1 AS name) name;
SELECT row_to_json(a) FROM generate_series(1, 2) a;
SELECT row_to_json(1);
SELECT row_to_json('{}'::json);
SELECT row_to_json(nothing) FROM post;
SELECT row_to_json();

-- One value of many rows
SELECT json_agg(id), jsonb_agg(id), json_agg(title), jsonb_agg(title) FROM post;
SELECT json_agg(id) IS NULL, jsonb_agg(id) IS NULL, json_object_agg(id, id) IS NULL, jsonb_object_agg(id, id) IS NULL FROM post WHERE id > 99;
SELECT json_agg(title ORDER BY title), json_agg(title ORDER BY title DESC), jsonb_agg(title ORDER BY title NULLS FIRST, id DESC) FROM post;
SELECT json_agg(id ORDER BY title), json_agg(title ORDER BY id DESC) FROM post;
SELECT json_agg(title ORDER BY id) FILTER (WHERE id > 10), json_agg(title) FILTER (WHERE title IS NULL), jsonb_agg(title) FILTER (WHERE id > 99) FROM post;
SELECT json_agg(DISTINCT person_id), jsonb_agg(DISTINCT title), json_agg(DISTINCT title ORDER BY title DESC) FROM post;
SELECT json_agg(DISTINCT x), json_agg(DISTINCT x) FILTER (WHERE x > 1 OR x IS NULL), json_agg(DISTINCT x) FILTER (WHERE x > 1)
    FROM (VALUES (10.0), (9), (NULL), (1.0), (1.00), (NULL), (10.00)) v (x);
SELECT json_agg(x ORDER BY x), json_agg(x ORDER BY -x) FROM (VALUES (10.0), (9), (NULL), (1.50)) v (x);
SELECT json_agg(tags ORDER BY id), jsonb_agg(tags ORDER BY id), json_agg(extra ORDER BY id), json_agg(raw ORDER BY id) FROM person;
SELECT json_agg(p ORDER BY id) FROM post p;
SELECT jsonb_agg(p ORDER BY id DESC) FROM post p;
SELECT p.id, json_agg(o ORDER BY o.id), json_agg(o) FILTER (WHERE o.id IS NOT NULL) FROM person p LEFT JOIN post o ON o.person_id = p.id GROUP BY p.id ORDER BY p.id;
SELECT coalesce(json_agg(x), '[]') FROM (SELECT id, title FROM post WHERE id > 99) x;
SELECT coalesce(json_agg(x ORDER BY id), '[]') FROM (SELECT id, title FROM post) x;
SELECT person_id, json_agg(json_build_object('id', id, 'title', title) ORDER BY id) FROM post GROUP BY person_id ORDER BY person_id;
SELECT p.name, a.posts FROM person p LEFT JOIN LATERAL (SELECT json_agg(json_build_array(o.id, o.title) ORDER BY o.id) AS posts FROM post o WHERE o.person_id = p.id) a ON true ORDER BY p.id;
SELECT p.id, (SELECT coalesce(jsonb_agg(x ORDER BY x.id), '[]') FROM (SELECT id, title FROM post WHERE person_id = p.id) x) AS posts FROM person p ORDER BY id;
SELECT json_object_agg(id, title ORDER BY id), jsonb_object_agg(id, title), json_object_agg(id, title) FILTER (WHERE id = 11) FROM post;
SELECT json_object_agg(id, p ORDER BY id), jsonb_object_agg('k', id ORDER BY id DESC) FROM post p;
SELECT json_object_agg(title, id) FROM post;
SELECT jsonb_object_agg(title, id) FROM post;
SELECT json_object_agg('{1}'::int[], id) FROM post;
SELECT json_agg('x') FROM post;
SELECT jsonb_agg(NULL) FROM post;
SELECT json_agg() FROM post;
SELECT json_agg(*) FROM post;
SELECT json_agg(id, title) FROM post;
SELECT json_object_agg(id) FROM post;
SELECT json_agg(DISTINCT raw) FROM person;
SELECT json_agg(raw ORDER BY raw) FROM person;
SELECT json_agg(p) FROM post p GROUP BY id;
SELECT id, json_agg(title) FROM post;
SELECT json_agg(json_agg(id)) FROM post;
SELECT id FROM post WHERE json_agg(id) IS NULL;

-- A list in one parameter, as some programs send it
CREATE TABLE note (id integer PRIMARY KEY, body jsonb);
PREPARE many (integer[], jsonb[]) AS INSERT INTO note SELECT * FROM unnest($1, $2);
EXECUTE many ('{1,2,3}', ARRAY['{"a": [1, 2]}', NULL, '"x"']::jsonb[]);
SELECT * FROM note ORDER BY id;
SELECT to_json(n) FROM note n ORDER BY id;
