-- What json and jsonb read and show, how jsonb sorts, and what a mistake in a text is called

SELECT '{"b": 1, "a": [1, 2.50, true, null, "x"], "aa": {}, "b": 2}'::jsonb, '{"b": 1,  "a" :[ ], "b":2}'::json;
SELECT ' [ ] '::jsonb, '{}'::jsonb, 'null'::jsonb, 'true'::jsonb, 'false'::jsonb, '"a"'::jsonb, '""'::jsonb, '{"": 1}'::jsonb;
SELECT ' [ ] '::json, ' 1'::json, '1 '::json, 'null'::json, '"\ud800"'::json, '"\u0000"'::json, '1e1000000'::json;
-- The keys that are shorter come first, and of two equal ones the last counts.
SELECT '{"ccc": 1, "bb": 2, "a": 3, "b": 4, "aa": 5, "": 6}'::jsonb;
SELECT '{"a": {"b": 1, "a": {"y": 1, "x": 2}}, "a": {"c": {"z": 1.0, "x": 2.00, "z": 3.000}, "b": 1.5}}'::jsonb;
SELECT '[{"b": 1.10, "a": 2.200}, 3.3000, {"d": {"b": 4.4, "a": 5}, "c": [{"f": 6.60, "e": 7}]}, 8.80]'::jsonb;
SELECT '{"b": {"b": 1.1, "a": 1.10}, "a": {"b": 2.2, "a": 2.20}, "b": {"b": 3.3, "a": 3.30}}'::jsonb;
-- Numbers keep all digits, and those behind the point.
SELECT '[0, -0, 0.0, -0.0, 1.0, 1.00, -1.50, 1e2, 1E+2, 1.50e1, 1e-3, 1.0e2, 100e-2, 10000, 100000000]'::jsonb;
SELECT '123456789012345678901234567890.1234567890123456789012345678901234567890'::jsonb, '-9223372036854775809'::jsonb;
SELECT '1e131072'::jsonb;
SELECT '1e-16384'::jsonb;
-- Escapes, control characters and halves of characters
SELECT '"\"\\\/\b\f\n\r\t\u0041\u00e9\u20ac\ud83d\ude00"'::jsonb, '"\u0001\u001f\u007f"'::jsonb, '"é€😀/"'::jsonb;
SELECT '"\"\\\/\b\f\n\r\t\u0041\u00e9\u20ac\ud83d\ude00"'::json;
SELECT '"\ud83d"'::jsonb;
SELECT '"\ude00"'::jsonb;
SELECT '"\ud83d\ud83d"'::jsonb;
SELECT '"\ud83dx"'::jsonb;
SELECT '"\ud83dé"'::jsonb;
SELECT '"\ud83d\n"'::jsonb;
SELECT '"\ud83d\u0041"'::jsonb;
SELECT '["abc\u0000def"]'::jsonb;
SELECT '"\u00zz"'::json;
SELECT '"\u12"'::json;
SELECT '"\u12é"'::jsonb;
SELECT '"\u12'::json;
SELECT '"\x"'::json;
SELECT '"é\é"'::jsonb;
SELECT '"\'::json;
SELECT '"abc'::jsonb;
SELECT E'"a\nb"'::json;
SELECT E'"a\tb"'::jsonb;
-- What isn't JSON
SELECT ''::json;
SELECT '  '::jsonb;
SELECT E'\n\n '::json;
SELECT 'x'::json;
SELECT 'tru'::jsonb;
SELECT 'truex'::json;
SELECT 'TRUE'::json;
SELECT 'nul l'::json;
SELECT 'NaN'::jsonb;
SELECT '01'::json;
SELECT '-'::json;
SELECT '--1'::json;
SELECT '+1'::json;
SELECT '.5'::json;
SELECT '-.5'::json;
SELECT '1.'::json;
SELECT '1.e+5'::json;
SELECT '1e'::json;
SELECT '1e5.3'::json;
SELECT '1_000'::jsonb;
SELECT 'é'::json;
SELECT '{'::json;
SELECT '}'::json;
SELECT '['::jsonb;
SELECT '[1'::json;
SELECT '[1,]'::json;
SELECT '[1 2]'::json;
SELECT '[1:2]'::json;
SELECT '[}'::json;
SELECT '{"a"'::json;
SELECT '{"a":'::json;
SELECT '{"a":1,}'::jsonb;
SELECT '{"a":}'::json;
SELECT '{"a" 1}'::json;
SELECT '{"a":1 "b"}'::json;
SELECT '{"a":1,2:3}'::json;
SELECT '{1:2}'::json;
SELECT '{a:1}'::json;
SELECT '{,}'::json;
SELECT '1 2'::jsonb;
SELECT '1}'::json;
-- The line of a mistake, and only the end of a long one
SELECT E'[1,\n2,\n  3 4]'::json;
SELECT E'[1,\r\n2,\r\n  3 4\r\n]'::jsonb;
SELECT E'[\n'::json;
SELECT '[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 1 5]'::json;
SELECT '[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 1 5]'::json;
SELECT '["ééééééééééééééééééééééé", "ééééééééé", x, 5]'::jsonb;

-- An empty array comes first, if it isn't inside of something. Then null, strings, numbers, false, true, arrays and objects.
CREATE TABLE sorted (place int, j jsonb);
INSERT INTO sorted VALUES
  (1, '[]'), (2, 'null'), (3, '""'), (4, '"a"'), (5, '"a b"'), (6, '"aa"'), (7, '"b"'), (8, '"é"'), (9, '-1e5'),
  (10, '-1.5'), (11, '0'), (12, '0.00'), (13, '1'), (14, '1.0'), (15, '1.5'), (16, '10000'), (17, 'false'), (18, 'true'),
  (19, '[null]'), (20, '["a"]'), (21, '[[]]'), (22, '[{}]'), (23, '[1, 2]'), (24, '[1, 3]'), (25, '[1, 2, 3]'),
  (26, '{}'), (27, '{"a": 1}'), (28, '{"a": 2}'), (29, '{"aa": 1}'), (30, '{"b": 1}'), (31, '{"b": 1, "d": 1}'),
  (32, '{"c": 1, "aa": 1}'), (33, NULL);
SELECT j FROM sorted ORDER BY j, place;
SELECT j FROM sorted ORDER BY j DESC, place LIMIT 5;
SELECT a.place, b.place FROM sorted a, sorted b WHERE a.j = b.j AND a.place < b.place ORDER BY 1, 2;
SELECT count(*), count(DISTINCT j) FROM sorted;
SELECT j, count(*) FROM sorted WHERE place > 9 AND place < 16 GROUP BY j ORDER BY j;
SELECT j FROM sorted WHERE j = '1.00' OR j <> '1' AND j < '2' AND j > '0' ORDER BY place;
SELECT '1'::jsonb = '1.0', '{"a": 1, "b": 2}'::jsonb = '{"b": 2.0, "a": 1}', '[1, 2]'::jsonb = '[2, 1]', '"1"'::jsonb = '1';
SELECT greatest('1'::jsonb, '"a"', '[]'), least('1'::jsonb, '"a"', '[]'), nullif('1.0'::jsonb, '1'), nullif('1'::jsonb, '2');
SELECT '1'::jsonb IN ('2', '1.0'), '3'::jsonb IN ('2', '1'), '1'::jsonb BETWEEN '0' AND '2', '1'::jsonb IS DISTINCT FROM '1.0';
SELECT DISTINCT j FROM sorted WHERE place IN (11, 12, 13) ORDER BY j;
SELECT j FROM sorted WHERE place = 12 UNION SELECT '0.0' ORDER BY 1;
SELECT a.place, b.place FROM sorted a JOIN sorted b USING (j) WHERE a.place = 13 ORDER BY 2;
SELECT place FROM sorted WHERE j = ANY ('{1,"\"a\"",[]}'::jsonb[]) ORDER BY place;

-- Casts
SELECT '1.5'::jsonb::int, '2.5'::jsonb::int, '1.50'::jsonb::numeric, '1.25'::jsonb::numeric(5,1), '1.5'::jsonb::float8, '1.5'::jsonb::real;
SELECT '7'::jsonb::smallint, '7'::jsonb::bigint, 'true'::jsonb::bool, 'null'::jsonb::int, 'null'::jsonb::bool, NULL::jsonb::int;
SELECT '"x"'::jsonb::int;
SELECT '[1]'::jsonb::bigint;
SELECT '{}'::jsonb::bool;
SELECT 'true'::jsonb::int;
SELECT '1'::jsonb::bool;
SELECT '300000'::jsonb::int2;
SELECT '1e400'::jsonb::int8;
SELECT ARRAY['1', '2.5']::jsonb[]::int[];
SELECT '{"b":1,"a":2}'::json::jsonb, '{"b":1,"a":2}'::jsonb::json, '{"b":1}'::jsonb::text, '{"b":1}'::json::text, '{"b":1}'::text::json, '"abc"'::jsonb::varchar(3);
SELECT '"\ud800"'::json::jsonb;
SELECT '1'::json::int;
SELECT 1::jsonb;
SELECT true::json;
SELECT '[1]'::jsonb::int[];
SELECT now()::jsonb;
SELECT json '{"a": 1}', jsonb '{"a":   1}';
SELECT '1'::json(3);
SELECT '1'::jsonb(3);
SELECT coalesce('1'::jsonb, '2'::json);
SELECT CASE WHEN true THEN '1'::jsonb ELSE '2'::json END;
SELECT CASE WHEN true THEN '1'::text ELSE '2'::jsonb END;
SELECT coalesce(NULL::jsonb, '{}'), CASE WHEN true THEN '1'::json ELSE '2' END;

-- In a table
CREATE TABLE kept (id int PRIMARY KEY, j jsonb NOT NULL DEFAULT '{}', t json DEFAULT '[1,  2]', CHECK (j <> '1'));
INSERT INTO kept (id) VALUES (1);
INSERT INTO kept VALUES (2, '{"b": 1, "a": 2}', '{"b": 1, "a": 2}'), (3, 'null', 'null'), (4, '"x"', NULL);
INSERT INTO kept VALUES (5, '1');
INSERT INTO kept VALUES (5, NULL);
INSERT INTO kept VALUES (5, '{');
INSERT INTO kept VALUES (5, 'x'::text);
INSERT INTO kept VALUES (5, 1);
INSERT INTO kept (id, t) VALUES (5, ARRAY[1]);
INSERT INTO kept VALUES (5, '{"z":1}'::json, '{"z":1}'::jsonb);
UPDATE kept SET j = '[1.50]' WHERE id = 1 RETURNING j, t;
SELECT * FROM kept ORDER BY id;
SELECT id FROM kept WHERE j = '{"a": 2, "b": 1}';
SELECT id, pg_typeof(j), pg_typeof(t), pg_typeof(ARRAY[j]) FROM kept WHERE id = 1;
ALTER TABLE kept ADD more jsonb DEFAULT '[]';
ALTER TABLE kept ALTER t TYPE jsonb USING t::jsonb;
SELECT * FROM kept ORDER BY t, id;
SELECT '{"{\"a\": 1.0}",NULL,"1.10","[]"}'::jsonb[], ARRAY['1.0'::jsonb] = ARRAY['1'::jsonb], '{"{\"a\":  1}"}'::json[];

-- A json has no order and no equal.
SELECT '1'::json = '1'::json;
SELECT '1'::json <> '1';
SELECT '1'::json < '1'::jsonb;
SELECT '1'::json IN ('1');
SELECT '1'::json IN ('1', '2');
SELECT '1'::json IS DISTINCT FROM '1'::json;
SELECT nullif('1'::json, '1'::json);
SELECT '1'::json = ANY (ARRAY['1'::json]);
SELECT ARRAY['1'::json] = ARRAY['1'::json];
SELECT '1'::json BETWEEN '1' AND '2';
SELECT CASE '1'::json WHEN '1' THEN 1 END;
SELECT greatest('1'::json, '2');
SELECT max('1'::json);
SELECT max('1'::jsonb);
SELECT DISTINCT '1'::json;
SELECT '1'::json UNION SELECT '1'::json;
SELECT '1'::json UNION ALL SELECT '1'::json;
SELECT count(DISTINCT '1'::json);
SELECT x FROM (VALUES ('1'::json)) v(x) ORDER BY x;
SELECT x FROM (VALUES ('1'::json)) v(x) GROUP BY x;
SELECT array_agg FROM (VALUES (ARRAY['1'::json])) v(array_agg) ORDER BY 1;
CREATE TABLE n (j json UNIQUE);
CREATE TABLE n (j json PRIMARY KEY);
SELECT '1'::jsonb = 1;
SELECT '1'::jsonb = '1'::text;
SELECT '1'::jsonb + 1;
SELECT - '1'::jsonb;
SELECT '1'::jsonb LIKE '1';
SELECT length('1'::json);
SELECT concat('{"b":1}'::jsonb, 1, '{"b":1}'::json), format('%s %L', '{"b":1}'::jsonb, '{"b":1}'::json), quote_literal('"a''b"'::jsonb);
