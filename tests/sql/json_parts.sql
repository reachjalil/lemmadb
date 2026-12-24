-- Functions that take a JSON apart or change a part of it
\pset null '(null)'
CREATE TABLE doc (id integer PRIMARY KEY, body jsonb, raw json);
INSERT INTO doc VALUES
    (1, '{"name": "Ada", "tags": ["x", "y"], "size": {"w": 1.50, "h": null}}', '{"b": 1,  "a": [1, 2], "b": "\u00e9"}'),
    (2, '[1, "two", null, [3], {"k": 4}]', '[1,  "two", null, [3], {"k" : 4}]'),
    (3, '"text"', '"te\nxt"'),
    (4, '{}', '[]'),
    (5, NULL, NULL);

-- What it is
SELECT id, jsonb_typeof(body), json_typeof(raw) FROM doc ORDER BY id;
SELECT jsonb_typeof('1'), json_typeof('-1.5e3'), jsonb_typeof('true'), json_typeof('null'), jsonb_typeof('null'), json_typeof('"a"');
SELECT jsonb_array_length(body), json_array_length(raw) FROM doc WHERE id = 2;
SELECT jsonb_array_length('[]'), json_array_length('[]'), jsonb_array_length(NULL), json_array_length('[[1, 2], []]');
SELECT jsonb_array_length('{"a": 1}');
SELECT json_array_length('{"a": 1}');
SELECT jsonb_array_length('1');
SELECT json_array_length('null');
SELECT jsonb_typeof(1);
SELECT json_typeof('{}'::jsonb);
SELECT jsonb_typeof();

-- One part
SELECT jsonb_extract_path(body, 'size', 'w'), jsonb_extract_path_text(body, 'size', 'w'), jsonb_extract_path_text(body, 'tags', '-1') FROM doc ORDER BY id;
SELECT json_extract_path(raw, 'a', '1'), json_extract_path_text(raw, 'b'), json_extract_path(raw, '1') FROM doc ORDER BY id;
SELECT jsonb_extract_path('{"a": 1}', NULL), jsonb_extract_path('{"a": null}', 'a'), jsonb_extract_path_text('{"a": null}', 'a'), json_extract_path_text('[1]', 'a');
SELECT jsonb_extract_path('{"a": {"1": 2}}', 'a', 1::text);
SELECT jsonb_extract_path('{}');
SELECT jsonb_extract_path('{}', 1);

-- A form for people, and one without nulls
SELECT jsonb_pretty(body) FROM doc ORDER BY id;
SELECT jsonb_pretty('[]'), jsonb_pretty('[[], {}, {"a": []}]');
SELECT jsonb_strip_nulls(body), json_strip_nulls(raw) FROM doc ORDER BY id;
SELECT json_strip_nulls('{"a": 1, "b": null, "c": [1, null, {"d": null, "e": "\u00e9\n"}], "f": {"g": null}, "a": null}');
SELECT jsonb_strip_nulls('{"a": 1, "b": null, "c": [1, null, {"d": null, "e": 2}], "f": {"g": null}}');
SELECT json_strip_nulls('[1, null, {"a": null}, [null]]', true), jsonb_strip_nulls('[1, null, {"a": null}, [null], 1.50]', true), jsonb_strip_nulls('null'), json_strip_nulls(' null ', true);
SELECT json_strip_nulls(NULL), jsonb_strip_nulls('{"a": null}', NULL);

-- Another value at a path
SELECT jsonb_set('{"a": 1, "b": [1, 2, {"c": 3}]}', '{a}', '"x"'), jsonb_set('{"a": 1, "b": [1, 2, {"c": 3}]}', '{b,2,c}', '[4]');
SELECT jsonb_set('{"a": 1}', '{b}', '2'), jsonb_set('{"a": 1}', '{b}', '2', false), jsonb_set('{"a": 1}', '{a}', '2', false);
SELECT jsonb_set('{"a": 1}', '{b,c}', '2'), jsonb_set('{"a": 1}', '{a,c}', '2'), jsonb_set('{"a": 1}', '{}', '2');
SELECT jsonb_set('[1, 2, 3]', '{0}', '9'), jsonb_set('[1, 2, 3]', '{-1}', '9'), jsonb_set('[1, 2, 3]', '{3}', '9'), jsonb_set('[1, 2, 3]', '{99}', '9');
SELECT jsonb_set('[1, 2, 3]', '{-3}', '9'), jsonb_set('[1, 2, 3]', '{-4}', '9'), jsonb_set('[1, 2, 3]', '{-4}', '9', false), jsonb_set('[1, 2, 3]', '{3}', '9', false);
SELECT jsonb_set('{}', '{a}', '1'), jsonb_set('{}', '{a}', '1', false), jsonb_set('[]', '{5}', '1'), jsonb_set('[]', '{a}', '1', false), jsonb_set('[]', '{-5}', '1');
SELECT jsonb_set('{"a": []}', '{a,0}', '1'), jsonb_set('{"a": {}}', '{a,b}', '1'), jsonb_set('{"a": {}}', '{a,b,c}', '1'), jsonb_set('{"bb": 1, "c": 2}', '{a}', '1.50');
SELECT jsonb_set('{"a": 1}', '{a}', NULL), jsonb_set(NULL, '{a}', '1'), jsonb_set('{"a": 1}', NULL, '1'), jsonb_set('{"a": 1}', '{a}', '1', NULL);
SELECT jsonb_set('[]', '{a}', '1');
SELECT jsonb_set('[1]', '{a}', '1');
SELECT jsonb_set('{"a": [1]}', '{a,1x}', '1');
SELECT jsonb_set('[1]', '{99999999999}', '1');
SELECT jsonb_set('1', '{a}', '1');
SELECT jsonb_set('null', '{}', '1');
SELECT jsonb_set('{"a": 1}', '{NULL}', '1');
SELECT jsonb_set('{"a": {}}', '{a,NULL}', '1');
SELECT jsonb_set('{"a": 1}', '{b,NULL}', '1');
SELECT jsonb_set('{"a": 1}', '{{a,b}}', '1');
SELECT jsonb_insert('{"a": [0, 1, 2]}', '{a,1}', '"new"'), jsonb_insert('{"a": [0, 1, 2]}', '{a,1}', '"new"', true), jsonb_insert('{"a": [0, 1, 2]}', '{a,-1}', '"new"', true);
SELECT jsonb_insert('[0, 1]', '{5}', '9'), jsonb_insert('[0, 1]', '{-5}', '9'), jsonb_insert('[0, 1]', '{-5}', '9', true), jsonb_insert('[]', '{1}', '9'), jsonb_insert('[0, 1]', '{0}', '9');
SELECT jsonb_insert('{"a": 1}', '{b}', '2'), jsonb_insert('{"a": 1}', '{b,c}', '2'), jsonb_insert('{"a": {}}', '{a,c}', '2'), jsonb_insert('{"a": 1}', '{}', '2');
SELECT jsonb_insert('{"a": 1}', '{a}', '2');
SELECT jsonb_insert('{"a": {"b": 1}}', '{a,b}', '2', true);
SELECT jsonb_insert('1', '{a}', '2');
-- What stands beside a change keeps its zeros, and so does what comes in.
SELECT jsonb_set(j, '{b}', '4.0'), jsonb_set(j, '{a,-1}', '[]'), jsonb_insert(j, '{a,0}', '[5.00]'), j #- '{b}', j - 'a', j || '{"b":2.00,"aa":0.0}'
    FROM (SELECT '{"a":[1.50,{"z":0.10}],"b":2,"c":3.00}'::jsonb) AS t(j);
SELECT '[1.50,2,3.00]'::jsonb - 1, '[1.50,2,3.00]'::jsonb #- '{-1}', '1.0'::jsonb || '[2.00]', '[1.50,"a",3.00]'::jsonb - 'a';
UPDATE doc SET body = jsonb_set(body, '{size,w}', to_jsonb(id + 1)) WHERE id = 1 RETURNING body;

-- Rows
SELECT * FROM jsonb_array_elements('[1, "a", null, [2, 3], {"b": 1.50}]');
SELECT * FROM json_array_elements('[1, "a", null, [2,  3], {"b":  1.50}]');
SELECT * FROM jsonb_array_elements_text('[1, "a", null, [2, 3], {"b": 1.50}]');
SELECT * FROM json_array_elements_text('[1, "a\u00e9", null, [2,  3], {"b":  1.50}]');
SELECT * FROM jsonb_array_elements('[]');
SELECT * FROM jsonb_array_elements(NULL);
SELECT e ->> 'n' AS n, e.value, e FROM jsonb_array_elements('[{"n": 1}, {"n": 2}]') e;
SELECT elem, place FROM jsonb_array_elements('["a", "b"]') WITH ORDINALITY AS t (elem, place) ORDER BY place DESC;
SELECT value, ordinality FROM jsonb_array_elements_text('["a", "b"]') WITH ORDINALITY;
SELECT t.x, t FROM json_array_elements_text('["a", "b"]') AS t (x);
SELECT id, tag FROM doc, jsonb_array_elements_text(body -> 'tags') AS tag WHERE id = 1;
SELECT id, count(t) FROM doc LEFT JOIN jsonb_array_elements(CASE jsonb_typeof(body) WHEN 'array' THEN body END) t ON true GROUP BY id ORDER BY id;
SELECT id FROM doc WHERE EXISTS (SELECT 1 FROM jsonb_array_elements(body -> 'tags') t WHERE t #>> '{}' = 'y');
SELECT id, (SELECT json_agg(x.value ORDER BY x.value DESC) FROM jsonb_array_elements_text(body -> 'tags') x) FROM doc WHERE id = 1;
SELECT * FROM jsonb_each('{"b": 1.50, "aa": "x", "c": null, "d": [1, 2]}');
SELECT * FROM jsonb_each_text('{"b": 1.50, "aa": "x", "c": null, "d": [1, 2]}');
SELECT * FROM json_each('{"b": 1.50, "aa": "x\u00e9", "b": null, "d": [1,  2]}');
SELECT * FROM json_each_text('{"b": 1.50, "aa": "x\u00e9", "b": null, "d": [1,  2]}');
SELECT * FROM jsonb_each('{}');
SELECT k, v FROM jsonb_each('{"a": 1}') AS e (k, v);
SELECT e.key, e.value FROM jsonb_each_text('{"a": 1}') e;
SELECT doc.id, e.key, e.value -> 0 FROM doc CROSS JOIN LATERAL jsonb_each(body) e WHERE jsonb_typeof(body) = 'object' ORDER BY id, key;
SELECT * FROM jsonb_each('{"a": 1, "b": 2}') WITH ORDINALITY;
SELECT * FROM jsonb_object_keys('{"b": 1, "aa": 2, "a": 3}');
SELECT k FROM json_object_keys('{"b": 1, "aa": 2, "b": 3}') k;
SELECT * FROM jsonb_array_elements('{"a": 1}');
SELECT * FROM jsonb_array_elements('1');
SELECT * FROM json_array_elements('{"a": 1}');
SELECT * FROM json_array_elements('1');
SELECT * FROM jsonb_array_elements_text('{"a": 1}');
SELECT * FROM json_array_elements_text('null');
SELECT * FROM jsonb_each('[1]');
SELECT * FROM jsonb_each('1');
SELECT * FROM jsonb_each_text('[1]');
SELECT * FROM json_each('[1]');
SELECT * FROM json_each('1');
SELECT * FROM json_each_text('[1]');
SELECT * FROM jsonb_object_keys('[1]');
SELECT * FROM jsonb_object_keys('1');
SELECT * FROM json_object_keys('[1]');
SELECT * FROM json_object_keys('1');
SELECT * FROM jsonb_each(1);
SELECT * FROM jsonb_array_elements('[1]') x WHERE y = 1;
SELECT x.y FROM jsonb_array_elements('[1]') x;
