-- Functions that give rows in the list of a query: they come in step for each row, and NULL fills up the shorter ones.
CREATE TABLE post (id int PRIMARY KEY, tags text[], n int);
INSERT INTO post VALUES (1, '{a,b}', 2), (2, '{}', 0), (3, NULL, NULL), (4, '{c,NULL,a}', 3);
SELECT generate_series(1, 3);
SELECT generate_series(1, 3) + 1 AS next, generate_series(1, 2), 'x' || 1 AS same;
SELECT generate_series(1, 3) AS n, generate_series(1, 3) AS m;
SELECT generate_series(1, 0), 5;
SELECT generate_series(timestamp '2026-01-01', timestamp '2026-01-02', interval '12 hours');
SELECT unnest('{1,2}'::int[]) + 1 AS a, unnest('{1,2}'::int[]) AS b, unnest('{x}'::text[]) AS c;
SELECT *, unnest(tags) AS tag FROM post ORDER BY id;
SELECT id, unnest(tags) AS tag, generate_subscripts(tags, 1) AS at, generate_series(1, n + 1) FROM post ORDER BY id;
SELECT id, upper(unnest(tags)) || '!' AS loud FROM post WHERE id > 1 ORDER BY id;

-- Order, limits, equal rows and groups come after them
SELECT id, unnest(tags) FROM post ORDER BY id DESC;
SELECT id, unnest(tags) FROM post ORDER BY id DESC LIMIT 2;
SELECT id, unnest(tags) FROM post ORDER BY id LIMIT 2 OFFSET 1;
SELECT id, unnest(tags) AS tag FROM post ORDER BY unnest(tags) DESC, id;
SELECT id FROM post ORDER BY unnest(tags), id;
SELECT DISTINCT unnest(tags) AS tag FROM post ORDER BY tag;
SELECT DISTINCT ON (id) id, unnest(tags) AS tag FROM post ORDER BY id, tag;
SELECT unnest(tags) AS tag, count(*) FROM post GROUP BY tag ORDER BY tag;
SELECT concat(unnest(tags), '.'), sum(n) FROM post GROUP BY 1 HAVING count(*) > 0 ORDER BY 2, 1;
SELECT unnest(tags), sum(n) FROM post GROUP BY unnest(tags) ORDER BY 1;

-- In queries inside of others
SELECT * FROM (SELECT id, unnest(tags) AS tag FROM post) t WHERE tag = 'a' ORDER BY id;
SELECT * FROM (SELECT id, generate_series(1, n) AS i FROM post) t WHERE i > 1 AND id > 1 ORDER BY id, i;
SELECT id, (SELECT count(*) FROM (SELECT unnest(post.tags)) s), ARRAY(SELECT unnest(post.tags) ORDER BY 1) FROM post ORDER BY id;
SELECT id, s.tag, s.at FROM post LEFT JOIN LATERAL (SELECT unnest(tags) AS tag, generate_subscripts(tags, 1) AS at) s ON true ORDER BY id, at;
SELECT a.id, unnest(b.tags) FROM post a LEFT JOIN post b ON a.id = b.id AND b.id = 1 ORDER BY 1;
SELECT id FROM post WHERE 'a' IN (SELECT unnest(tags)) ORDER BY id;
SELECT id FROM post WHERE EXISTS (SELECT unnest(tags)) ORDER BY id;
WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + generate_series(1, 2) FROM t WHERE n < 4) SELECT * FROM t ORDER BY n;
SELECT generate_series(1, 2) UNION SELECT generate_series(2, 3) ORDER BY 1;
CREATE VIEW tagged AS SELECT id, unnest(tags) AS tag FROM post;
SELECT * FROM tagged WHERE id = 4;
INSERT INTO post SELECT generate_series(10, 12), '{z}', 1;
SELECT count(*), sum(id) FROM post;
SELECT jsonb_array_elements('[1, {"a": 2}]'), jsonb_object_keys('{"b": 1}');
SELECT i.indkey, unnest(i.indkey) AS attnum, generate_subscripts(i.indkey, 1) AS ord FROM pg_index i WHERE i.indexrelid = 'post_pkey'::regclass;

-- Where none can be
SELECT 1 WHERE generate_series(1, 2) = 1;
SELECT 1 FROM post HAVING generate_series(1, 2) = 1;
SELECT 1 LIMIT generate_series(1, 2);
SELECT 1 OFFSET generate_series(1, 2);
SELECT sum(generate_series(1, 2));
SELECT count(*) FILTER (WHERE generate_series(1, 2) = 1);
SELECT CASE WHEN true THEN generate_series(1, 2) END;
SELECT coalesce(generate_series(1, 2), 1);
SELECT coalesce(sum(generate_series(1, 2)), 1);
SELECT sum(coalesce(generate_series(1, 2), 1));
SELECT 1 WHERE sum(generate_series(1, 2)) > 1;
SELECT 1 WHERE coalesce(generate_series(1, 2), 1) > 1;
SELECT NOT generate_series(1, 2) = 1;
SELECT generate_series(1, 2) = 1 AND true;
SELECT generate_series(1, 2) = 1 IS TRUE;
SELECT * FROM generate_series(1, generate_series(1, 2));
SELECT * FROM abs(generate_series(1, 2));
SELECT * FROM post a JOIN post b ON a.id = generate_series(1, 2);
VALUES (generate_series(1, 2)), (5);
INSERT INTO post VALUES (generate_series(20, 21), '{z}', 1), (30, NULL, 1);
INSERT INTO post VALUES (22, '{z}', 1) RETURNING generate_series(1, 2);
UPDATE post SET n = generate_series(1, 2);
DELETE FROM post WHERE generate_series(1, 2) = 1;
CREATE TABLE counted (n int DEFAULT generate_series(1, 2));
CREATE TABLE counted (n int CHECK (n > generate_series(1, 2)));
PREPARE one (int) AS SELECT $1;
EXECUTE one (generate_series(1, 2));

-- The entries of an array with their places, as the JDBC driver asks for the columns of a key
SELECT information_schema._pg_expandarray('{7,NULL,9}'::smallint[]) AS both;
SELECT (information_schema._pg_expandarray('{a,"b,)"}'::text[])).x, (information_schema._pg_expandarray('{a,b}'::text[])).n AS place;
SELECT * FROM information_schema._pg_expandarray('{{1,2},{3,4}}'::int[]);
SELECT place, x, o FROM information_schema._pg_expandarray('{a,b}'::text[]) WITH ORDINALITY AS e (x, place, o) WHERE place > 1;
SELECT * FROM information_schema._pg_expandarray(NULL::int[]);
SELECT (r.both).x + 1 AS next, (r.both).n, r.both::text, pg_typeof(r.both), pg_typeof((r.both).x)
  FROM (SELECT information_schema._pg_expandarray('{7,NULL,9}'::smallint[]) AS both) r;
SELECT r.name, r.place, r.of FROM (SELECT attname AS name, conname AS of, (information_schema._pg_expandarray(conkey)).n AS place,
    information_schema._pg_expandarray(conkey) AS both, attnum FROM pg_constraint JOIN pg_attribute ON attrelid = conrelid
    WHERE contype = 'p' AND conrelid = 'post'::regclass) r WHERE r.attnum = (r.both).x;
SELECT e.x, e.n, pg_get_indexdef(i.indexrelid, e.n, false) FROM pg_index i
  JOIN information_schema._pg_expandarray(i.indkey) e ON 1 = 1 WHERE i.indrelid = 'post'::regclass;
SELECT (information_schema._pg_expandarray('{1}'::int[])).y;
SELECT (r.both).y FROM (SELECT information_schema._pg_expandarray('{1}'::smallint[]) AS both) r;
SELECT information_schema._pg_expandarray(5);
SELECT * FROM information_schema._pg_expandarray(5);
SELECT _pg_expandarray('{1}'::int[]);
