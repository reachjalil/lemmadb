-- What is at a key, at a place and at a path of a JSON
SELECT '{"a":{"b":[1,2,{"c":"x"}]}}'::jsonb -> 'a', '{"a":{"b":[1, 2]}}'::json -> 'a', '{"a":"x"}'::jsonb ->> 'a', '{"a":"x\n\u00e9"}'::json ->> 'a';
SELECT '{"a":null}'::json -> 'a', '{"a":null}'::json ->> 'a', '{"a":null}'::jsonb -> 'a', '{"a":null}'::jsonb ->> 'a', '{"a":1}'::jsonb -> 'b', '{"a":1}'::json ->> 'b';
SELECT '[1,2,3]'::jsonb -> 0, '[1,2,3]'::jsonb -> -1, '[1,2,3]'::json -> -1, '[1,2,3]'::json -> 5, '[1,2,3]'::json -> -4, '[1,2,3]'::jsonb ->> 1;
SELECT '[1,2,3]'::jsonb -> 'a', '[1,2,3]'::jsonb -> '0', '{"0":1}'::jsonb -> 0, '{"0":1}'::jsonb -> '0', '1'::json -> 0, '1'::json -> 'a', '"a"'::jsonb -> 'a';
SELECT '1'::jsonb -> 0, '1'::jsonb -> -1, '1'::jsonb -> 1, '"x"'::jsonb ->> 0, 'null'::jsonb -> 0, 'null'::jsonb ->> 0, '1'::jsonb #> '{0}';
SELECT '{ "a" : { "b" : 1 , "c":2 } , "a" : [ 1 , 2 ] }'::json -> 'a', '[ { "a": 1 } , 2 ]'::json -> 0, '[ { "a": 1 } , "x" ]'::json ->> 0, '[ { "a": 1 } , "x\ty" ]'::json ->> 1;
SELECT '{"a\"b": 1, "é": 2, "\u0061": 3}'::json -> 'a"b', '{"é": 2}'::json -> 'é', '{"\u0061": 3}'::json -> 'a', '{"a\"b": 1}'::jsonb -> 'a"b';
SELECT '{"a": 1.50, "b": [2.0, 3]}'::jsonb -> 'a', '{"a": 1.50, "b": [2.0, 3]}'::jsonb -> 'b', '{"a": 1.50, "b": [2.0, 3]}'::jsonb -> 'b' -> 0, '[[], {}]'::jsonb -> 0, ('[[], {}]'::jsonb -> 0) = '[]';
SELECT '{"a": 1}'::jsonb -> 1::smallint, '{"a": 1}'::jsonb -> 'a'::varchar, '{"a": 1}'::jsonb -> 'a'::char(3), '{"a": 1}'::jsonb -> 'a'::name;
SELECT '{"a":{"b":[1,2,{"c":"x"}]}}'::jsonb #> '{a,b,2,c}', '{"a":{"b":[1,2,{"c":"x"}]}}'::jsonb #>> '{a,b,2,c}', '{"a":{"b":[1,2,{"c": "x"}]}}'::json #> '{a,b,-1}', '{"a":{"b":[1,2,{"c":"x"}]}}'::json #>> '{a,b,-1,c}';
SELECT '{"a":1}'::jsonb #> '{}', '{"a": 1}'::json #> '{}', '"a"'::jsonb #>> '{}', '"a"'::json #>> '{}', '1'::jsonb #> '{a}', '1'::json #> '{0}', 'null'::json #>> '{}', 'null'::jsonb #> '{}';
SELECT '[1,2]'::json #> '{x}', '[1,2]'::json #> '{1x}', '[1,2]'::json #> '{" 1"}', '[1,2]'::jsonb #> '{+1}', '[1,2]'::json #> '{99999999999}', '[1,2]'::jsonb #> '{""}';
SELECT '{"a":1}'::json #> '{a,NULL}', '{"a":1}'::jsonb #> '{NULL}', '{"a":{"b":1}}'::jsonb #> '{{a,b}}', '{"a":{"b":1}}'::json #>> '{{a,b}}';
-- If a key is there twice, the last part counts to which the whole path leads. All of a json is read for a path, and each escape in it.
SELECT '{"a":{"b":1},"a":{"c":2}}'::json #> '{a,b}', '{"a":{"b":1},"a":{"b":2}}'::json #> '{a,b}', '{"a":[1,2],"a":3}'::json #>> '{a,-1}', '{"a":{"b":1},"a":{"b":null}}'::json #>> '{a,b}', '{"a":{"b":1},"a":{"b":null}}'::json #> '{a,b}';
SELECT json_extract_path('{"a":{"b":[1,{"c":2}]},"a":{"b":[3]}}'::json, 'a', 'b', '1', 'c'), '{"a":{"b":1},"a":{"c":2}}'::json -> 'a' -> 'b', '{"a":{"b":{"a":1}},"b":2}'::json #> '{a,b}', '{"b":{"a":1},"a":[[],{"a":3}]}'::json #> '{a,1,a}';
SELECT '[[1,2],[4,[5,6]],"x"]'::json #> '{1,-1,0}', '[[1,2,3],[4,[5,6]],"x"]'::json #> '{-3,-3}', '[[1,2,3],[4,[5,6]],"x"]'::json #> '{-4,0}', '[[],[[]]]'::json #> '{-1,-1}', '[[],[[]]]'::json #> '{0,0}', '[1,2]'::json -> '1', '{"1":2}'::json -> 1;
SELECT '["\ud83d"]'::json #> '{NULL}', '["\ud83d"]'::json -> NULL::int;
SELECT '"\ud83d"'::json -> 'a';
SELECT '["\ud83d"]'::json -> 'a';
SELECT '["\ud83d", 1]'::json #> '{x}';
SELECT '["\u0000"]'::json #> '{}';
SELECT '[e5]'::json;
SELECT null::jsonb -> 'a', '{}'::jsonb -> null, '{}'::jsonb ->> null, '{"a":1}'::jsonb #> null;
SELECT '{"a":"\ud800"}'::json -> 'a';
SELECT '{"a":"\ud800", "b":1}'::json -> 'b';
SELECT '{"a":"\u0000"}'::json ->> 'a';
SELECT '{"a": 1}'::jsonb -> 1::bigint;
SELECT '{"a": 1}'::jsonb -> 1.5;
SELECT '{"a": 1}' -> 'a';
SELECT null -> 'a';
SELECT '{"a": 1}'::text -> 'a';
SELECT 1 ->> 'a';
SELECT '{"a":1}'::json #> 'a';
SELECT '{"a":1}'::json #> ARRAY[1];
SELECT '{"a":1}'::json #> 'a'::text;

-- Whether a jsonb has a key, or all that is in another one
SELECT '{"a":1}'::jsonb ? 'a', '{"a":1}'::jsonb ? 'b', '["a",1]'::jsonb ? 'a', '["a",1]'::jsonb ? '1', '"a"'::jsonb ? 'a', '1'::jsonb ? '1', '{"a":1}'::jsonb ? null;
SELECT '{"a":1}'::jsonb ?| '{b,a}', '{"a":1}'::jsonb ?& '{b,a}', '{"a":1}'::jsonb ?& '{a}', '{"a":1}'::jsonb ?& '{}', '{"a":1}'::jsonb ?| '{}', '{"a":1}'::jsonb ?| '{NULL}', '{"a":1}'::jsonb ?& '{NULL,a}', '["a","b"]'::jsonb ?& ARRAY['b','a'];
SELECT '{"a":1}'::json ? 'a';
SELECT '{"a":1}'::jsonb ? 1;
SELECT '{"a":1,"b":[1,2,3],"c":{"d":1,"e":2}}'::jsonb @> '{"b":[3,1]}', '{"a":1}'::jsonb @> '{"a":1.0}', '{"a":1}'::jsonb @> '{}', '{"a":1}'::jsonb @> '[]', '[]'::jsonb @> '{}', '[1,2,[1,3]]'::jsonb @> '[[1]]', '[1,2,[1,3]]'::jsonb @> '[3]';
SELECT '["a","b"]'::jsonb @> '"a"', '"a"'::jsonb @> '["a"]', '"a"'::jsonb @> '"a"', '1'::jsonb @> '1.0', '{"c":{"d":1,"e":2}}'::jsonb @> '{"c":{"d":1}}', '{"c":{"d":1,"e":2}}'::jsonb @> '{"c":1}', '{"c":[1]}'::jsonb @> '{"c":1}';
SELECT '[{"a":1,"b":2}]'::jsonb @> '[{"a":1}]', '[1,1]'::jsonb @> '[1,1,1]', '[null]'::jsonb @> '[null]', '{"a":null}'::jsonb @> '{"a":null}', '{"b":1}'::jsonb @> '{"a":null}', '[]'::jsonb @> '[]', '[1]'::jsonb @> '[]', '[]'::jsonb @> '[1]', '[]'::jsonb @> '1';
SELECT '1'::jsonb @> '[]', '1'::jsonb @> '{}', '[[]]'::jsonb @> '[[]]', '[1]'::jsonb @> '[[]]', '[{"a":[1,2]}]'::jsonb @> '[{"a":[2]},{"a":[1]}]', '[[1,2],[3]]'::jsonb @> '[[2],[3]]', '[[1,2],[3]]'::jsonb @> '[[2,3]]';
SELECT '{"aa":1,"b":2,"ccc":{"x":1}}'::jsonb @> '{"b":2,"ccc":{}}', '{"aa":1,"b":2}'::jsonb @> '{"c":1,"aa":1}', '{"b":[3,1]}'::jsonb <@ '{"b":[1,2,3]}', '{"a":1}' <@ '{"a":1,"b":2}'::jsonb, '{"a":1}' @> NULL::jsonb;
SELECT '{"a":1}'::json @> '{"a":1}';
SELECT '{"a":1}'::jsonb @> '{"a":1}'::json;
SELECT '{"a":1}' @> '{"a":1}';
SELECT '{"a":1}'::jsonb @> 'a';
SELECT '{"a":1}'::jsonb @> 1;
SELECT '{"a":1}'::jsonb && '{"a":1}';

-- Two of them together
SELECT '{"a":1,"b":2}'::jsonb || '{"b":3.0,"c":4}', '[1,2]'::jsonb || '[2,3.50]', '[1.10]'::jsonb || '2', '1'::jsonb || '2', '1'::jsonb || '[2]', '{"a":1}'::jsonb || '[2]', '[2]'::jsonb || '{"a":1}';
SELECT '{}'::jsonb || '{}', '[]'::jsonb || '[]', '[]'::jsonb || '1', '[]'::jsonb || '{}', '{}'::jsonb || '[]', 'null'::jsonb || '1', '{"a":1}'::jsonb || null, '{"a":{"x":1}}'::jsonb || '{"a":{"y":1}}', '[[]]'::jsonb || '[[]]';
SELECT '{"a":1}'::jsonb || ' x'::text, 'x'::text || '{"a":1}'::jsonb, '{"a": 1}'::json || 'x', '[1]' || '[2]'::jsonb;
SELECT '1'::json || '2'::json;
SELECT '1'::jsonb || '2'::json;
SELECT '1'::jsonb || 2;

-- What is left without a key, a place or what is at a path
SELECT '{"a":1.0,"b":2.50}'::jsonb - 'a', '{"a":1,"b":2}'::jsonb - 'c', '["a","b","a"]'::jsonb - 'a', '[1,2,3]'::jsonb - 1, '[1,2,3]'::jsonb - -1, '[1,2,3]'::jsonb - 5, '[1,2,3]'::jsonb - -4;
SELECT '{"a":1,"b":2,"c":3}'::jsonb - '{a,b}'::text[], '["a","b","c"]'::jsonb - '{a,b}'::text[], '["a","b","c"]'::jsonb - ARRAY['a',null], '[]'::jsonb - 'a', '[]'::jsonb - 0, '{}'::jsonb - 'a', '{"a":1}'::jsonb - NULL::text;
SELECT '1'::jsonb - 'a';
SELECT '1'::jsonb - 0;
SELECT '{"a":1}'::jsonb - 0;
SELECT '1'::jsonb - '{a}'::text[];
SELECT '{"a":1}'::jsonb - 1.5;
SELECT '{"a":1}'::jsonb - 1::bigint;
SELECT '{"a":1}'::json - 'a';
SELECT '1'::jsonb - '1'::jsonb;
SELECT '{"a":{"b":[1,2,3]}}'::jsonb #- '{a,b,1}', '{"a":{"b":[1,2,3]}}'::jsonb #- '{a,b,-1}', '{"a":{"b":[1,2,3]}}'::jsonb #- '{a,c}', '{"a":1}'::jsonb #- '{a}', '{"a":1}'::jsonb #- '{}', '{"a":1}'::jsonb #- '{a,b}', '[1,2]'::jsonb #- '{5}', '[]'::jsonb #- '{a}', '[1,[2,3]]'::jsonb #- '{1,0}', '[[1],2]'::jsonb #- '{0,0}';
SELECT '[1,2]'::jsonb #- '{a}';
SELECT '1'::jsonb #- '{a}';
SELECT '{"a":[1]}'::jsonb #- '{a,x}';
SELECT '{"a":1}'::jsonb #- '{NULL}';
SELECT '[]'::jsonb #- '{NULL}', '{"a":[]}'::jsonb #- '{a,1}', '[1]'::jsonb #- '{0,a}', '{"a":1}'::jsonb #- '{b,NULL}', '[1,2]'::jsonb #- '{" 1"}';
SELECT '{"a":[]}'::jsonb #- '{a,x}';
SELECT '{"a":1}'::jsonb #- '{a,NULL}';
SELECT '[1,2]'::jsonb #- '{"1 "}';
SELECT '{"a":{"b":1}}'::jsonb #- '{{a,b}}';

-- Subscripts
SELECT ('{"a":{"b":1},"c":[1,2,3]}'::jsonb)['a'], ('{"a":{"b":1},"c":[1,2,3]}'::jsonb)['a']['b'], ('{"a":{"b":1},"c":[1,2,3]}'::jsonb)['c'][1], ('{"a":{"b":1},"c":[1,2,3]}'::jsonb)['c'][-1], ('{"a":{"b":1},"c":[1,2,3]}'::jsonb)['c']['1'];
SELECT ('[1,2]'::jsonb)[0], ('[1,2]'::jsonb)['x'], ('[1,2]'::jsonb)[null], ('{"1":2}'::jsonb)[1], ('1'::jsonb)[0], ('{"a":null}'::jsonb)['a'], ('{"a":1}'::jsonb)['a'::varchar];
SELECT ('[1,2]'::jsonb)[0:1];
SELECT ('[1,2]'::jsonb)[1.5];
SELECT ('[1,2]'::jsonb)[1::bigint];
SELECT ('[1,2]'::jsonb)[true];
SELECT ('[1,2]'::json)[0];

-- In a table, and beside other operators
CREATE TABLE docs (id int PRIMARY KEY, j jsonb, k text, t json);
INSERT INTO docs VALUES (1, '{"a":{"b":5},"tags":["x","y"],"n":10}', 'a', '{"a": {"b": 5}, "n": "10"}'), (2, '{"a":null,"tags":[],"n":9}', 'n', '[1, 2]'), (3, NULL, 'a', NULL), (4, '[{"a":1}]', 'z', '"x"');
SELECT id, j -> 'a', j ->> 'a', j -> k, j ->> k, t -> 'a', t ->> 'n', j #> '{a,b}', j['a']['b'], docs.j['n'] FROM docs ORDER BY id;
SELECT id FROM docs WHERE j @> '{"tags":["y"]}' OR j ? 'n' AND NOT j ? 'zz' ORDER BY id;
SELECT id FROM docs WHERE (j ->> 'n')::int > 9 ORDER BY id;
SELECT id FROM docs WHERE j ->> 'n' = '9' OR j -> 'a' -> 'b' = '5' ORDER BY id;
SELECT id, j ->> 'a' || 'x', j ->> 'a' IS NULL, j ->> 'a' LIKE '%b%', j -> 'n' IN ('10', '11'), j ->> 'n' IN ('9') FROM docs ORDER BY id;
SELECT j -> 'n' AS n, count(*) FROM docs GROUP BY j -> 'n' ORDER BY 1;
SELECT id FROM docs ORDER BY j ->> 'n', id;
SELECT id, (j -> 'n')::int + 1, (j -> 'n')::numeric / 4 FROM docs WHERE j ? 'n' ORDER BY id;
UPDATE docs SET j = j || '{"n": 11}' WHERE id = 1 RETURNING j;
UPDATE docs SET j = j - 'tags' WHERE id < 3;
SELECT id, j FROM docs WHERE id < 3 ORDER BY id;
DELETE FROM docs WHERE j -> 0 -> 'a' = '1' RETURNING id;
SELECT 1 - '1'::jsonb;
SELECT 5 - 3 -> 'a';
SELECT '{"a": 7}'::jsonb -> 'a' = '7', '{"a": "b"}'::jsonb ->> 'a' || 'c', 'x' || '{"a": "b"}'::jsonb ->> 'a';

-- For json, the first array long enough at a level resolves the negative subscript for that level.
SELECT '{"a":[1,2,3],"b":[4,5]}'::json #> '{b,-1}' AS json, '{"a":[1,2,3],"b":[4,5]}'::jsonb #> '{b,-1}' AS jsonb;
SELECT '{"a":[1],"b":[4,5]}'::json #>> '{b,-1}', '{"a":[1],"b":[4,5]}'::json #> '{b,-2}';
SELECT '{"a":[],"b":[4,5]}'::json #> '{b,-1}', '{"a":[1],"b":{"-1":"v"}}'::json #> '{b,-1}';
SELECT '[[1],[4,5]]'::json #> '{1,-1}', '[[1],[4,5]]'::jsonb #> '{1,-1}';
SELECT json_extract_path('{"a":{"a":[1,2]},"b":{"b":[4,5,6]}}'::json,'b','b','-1');
SELECT json_extract_path_text('{"a":[1],"b":[4,5],"b":[6,7,8]}'::json,'b','-1');
SELECT '{"a":[1],"c":[3,4,5],"b":[4,5]}'::json #> '{b,-2}', '{"a":[1],"b":[4,5]}'::json #> '{b,1}';
