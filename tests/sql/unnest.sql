-- unnest gives a row for each entry, whatever dimensions the array has.
SELECT * FROM unnest(ARRAY[3, 1, NULL]);
SELECT x FROM unnest(ARRAY[3, 1, NULL]) AS x ORDER BY x;
SELECT * FROM unnest('{{1,2},{3,4}}'::int[]) AS n;
SELECT * FROM unnest('{}'::int[]);
SELECT * FROM unnest(NULL::int[]);
SELECT unnest FROM unnest(ARRAY[1, 2]);
SELECT unnest.unnest, unnest.* FROM unnest(ARRAY[1, 2]);
SELECT u.x, u.* FROM unnest(ARRAY['a', 'b']) AS u (x);
SELECT * FROM unnest('{1.5,2}'::numeric(5, 2)[]) AS x;
SELECT upper(x) || '!' AS loud, pg_typeof(x) FROM unnest('{a,b}'::varchar(3)[]) x WHERE x <> 'a';
SELECT count(*), sum(x), min(x) FROM unnest(ARRAY[4, 5, NULL, 6]) x WHERE x > 4;
SELECT DISTINCT x FROM unnest(ARRAY[2, 1, 2]) x ORDER BY x LIMIT 1;
SELECT * FROM unnest(ARRAY[2, 1, 2]) x LIMIT 2;
SELECT * FROM unnest(ARRAY[2, 1, 2]) x LIMIT 1 OFFSET 1;
SELECT * FROM pg_catalog.unnest(ARRAY[1]);

-- WITH ORDINALITY numbers the rows from 1, and not as the array does.
SELECT * FROM unnest(ARRAY['a', 'b']) WITH ORDINALITY;
SELECT * FROM unnest(ARRAY['a', 'b']) WITH ORDINALITY AS u;
SELECT * FROM unnest(ARRAY['a', 'b']) WITH ORDINALITY AS u (x, n) ORDER BY n DESC;
SELECT * FROM unnest(ARRAY['a', 'b']) WITH ORDINALITY AS u (x);
SELECT * FROM unnest('[5:6]={7,8}'::int[]) WITH ORDINALITY;

-- Several arrays stand side by side, and NULLs fill up the shorter ones.
SELECT * FROM unnest(ARRAY[1, 2], ARRAY['a', 'b', 'c']);
SELECT * FROM unnest(ARRAY[1, 2], ARRAY['a', 'b', 'c']) AS t (a, b);
SELECT * FROM unnest(ARRAY[1, 2], ARRAY['a', 'b', 'c']) AS t (a);
SELECT * FROM unnest(ARRAY[1, 2], ARRAY['a', 'b', 'c']) AS t;
SELECT * FROM unnest(ARRAY[1, 2], ARRAY['a', 'b', 'c']) WITH ORDINALITY;
SELECT b, n FROM unnest(ARRAY[1, 2], ARRAY['a', 'b', 'c']) WITH ORDINALITY AS t (a, b, n) WHERE a IS NULL OR n = 1;
SELECT * FROM unnest('{1,2}'::int[], NULL::int[], '{}'::text[]);
SELECT * FROM unnest('{}'::int[], NULL::int[]);
SELECT pg_typeof(a), pg_typeof(b), pg_typeof(c) FROM unnest('{x}'::varchar(3)[], '{1}'::int2[]::integer[], '{1}'::numeric(5, 2)[]) AS t (a, b, c);
SELECT * FROM unnest(ARRAY[1, 2], ARRAY['a', 'b', 'c']) AS t (a, b, c);
SELECT unnest FROM unnest(ARRAY[1], ARRAY[2]);

-- What a program sends to add many rows at once
CREATE TABLE city (id serial PRIMARY KEY, name varchar(5), people int, coast bool, tags text[] DEFAULT '{}');
INSERT INTO city (name, people, coast) SELECT * FROM UNNEST(('{Rome,Oslo}')::varchar[], ('{3,1}'::int2[])::integer[], ('{t,f}'::bool[])::boolean[]) RETURNING id;
INSERT INTO city (name, people) SELECT name, people FROM unnest('{Kyiv,Lima}'::text[], '{4}'::bigint[]) AS new (name, people) RETURNING *;
INSERT INTO city (name) SELECT * FROM unnest('{Vienna}'::text[]);
UPDATE city SET people = (SELECT new.people FROM unnest('{1,2}'::int[], '{30,10}'::int[]) AS new (id, people) WHERE city.id = new.id) WHERE id < 3 RETURNING id, people;
UPDATE city SET tags = '{sea,NULL}' WHERE id = 1;
UPDATE city SET tags = '{{a,b},{c,d}}' WHERE id = 2;
UPDATE city SET tags = NULL WHERE id = 3;
SELECT id FROM city WHERE id IN (SELECT x FROM unnest(ARRAY[4, 1, NULL, 9]) AS x) ORDER BY id;
SELECT city.id, city.name, place FROM city JOIN unnest(ARRAY[4, 1]) WITH ORDINALITY AS wanted (id, place) ON wanted.id = city.id ORDER BY place;
PREPARE many AS INSERT INTO city (name, people) SELECT * FROM unnest($1::text[], $2::int[]) RETURNING id, name, people;
EXECUTE many ('{Bonn,Turin}', '{3}');
PREPARE listed (int2[], text[]) AS SELECT id, place, word FROM unnest($1, $2) WITH ORDINALITY AS w (id, word, place) JOIN city USING (id) ORDER BY place DESC;
EXECUTE listed ('{4,3,9,1}', '{a,b}');
PREPARE unclear AS SELECT * FROM unnest($1, $2);
DELETE FROM city WHERE name = ANY ('{Bonn,Turin}');

-- It can take the array from the row on its left.
SELECT id, tag FROM city, unnest(tags) AS tag ORDER BY id, tag;
SELECT id, tag, n FROM city CROSS JOIN unnest(city.tags) WITH ORDINALITY AS u (tag, n) ORDER BY id, n;
SELECT id, tag FROM city LEFT JOIN unnest(tags) AS tag ON true ORDER BY id, tag;
SELECT id, tag FROM city LEFT JOIN LATERAL unnest(tags) AS tag ON tag > 'b' ORDER BY id, tag;
SELECT id, a, b FROM city, unnest(tags, ARRAY[id, id]) AS u (a, b) ORDER BY id, a, b;
SELECT tag, count(*) FROM city, unnest(tags || ARRAY['all']) AS tag WHERE id <> 2 GROUP BY tag ORDER BY tag;
SELECT id, a, b FROM city, unnest(ARRAY[0], tags) AS u (a, b) WHERE id = 1;
SELECT id, ARRAY(SELECT b FROM unnest(ARRAY[0], tags) AS u (a, b)) FROM city ORDER BY id;
SELECT id FROM city WHERE EXISTS (SELECT 1 FROM unnest(tags) x WHERE x = 'sea');
SELECT id, (SELECT count(*) FROM unnest(tags)), ARRAY(SELECT upper(x) FROM unnest(tags) WITH ORDINALITY AS u (x, n) ORDER BY n DESC) FROM city ORDER BY id;
SELECT id FROM city WHERE 'c' IN (SELECT unnest FROM unnest(tags));
SELECT c.id, ARRAY(SELECT o.name FROM unnest(ARRAY[c.id + 1, c.id - 1]) WITH ORDINALITY near(id, place) JOIN city AS o ON near.id = o.id
    WHERE o.id < 4 ORDER BY near.place) AS near FROM city AS c ORDER BY c.id;
SELECT tag FROM unnest(tags) AS tag, city;

-- generate_subscripts gives the numbers that the entries have.
SELECT * FROM generate_subscripts('[0:2]={5,6,7}'::int[], 1);
SELECT * FROM generate_subscripts(ARRAY[1, 2, 3], 1, true) AS s;
SELECT * FROM generate_subscripts('{{1,2,3},{4,5,6}}'::int[], 2, false) WITH ORDINALITY AS g (s, n);
SELECT * FROM generate_subscripts('{{1,2,3},{4,5,6}}'::int[], 3);
SELECT * FROM generate_subscripts('{}'::int[], 1);
SELECT * FROM generate_subscripts(NULL::int[], 1);
SELECT * FROM generate_subscripts(ARRAY[1], NULL);
SELECT * FROM generate_subscripts(ARRAY[1], 1, NULL);
SELECT id, s, tags[s] FROM city, generate_subscripts(tags, 1) AS s ORDER BY id, s;
SELECT pg_typeof(s) FROM generate_subscripts(ARRAY['a'], 1) AS s;

-- What PostgreSQL refuses
SELECT * FROM unnest('{1,2}');
SELECT * FROM unnest(NULL);
SELECT * FROM unnest(1);
SELECT * FROM unnest();
SELECT * FROM unnest(*);
SELECT * FROM unnest(ARRAY[1], 2);
SELECT * FROM unnest(ARRAY[1], '{2}');
SELECT * FROM unnest(DISTINCT ARRAY[1]);
SELECT * FROM unnest(DISTINCT ARRAY[1], ARRAY[2]);
SELECT * FROM unnest(ARRAY[1], ARRAY[2] ORDER BY 1);
SELECT * FROM unnest(ARRAY[1] ORDER BY 1);
SELECT * FROM unnest(ARRAY[1]) AS t (a, b);
SELECT * FROM public.unnest(ARRAY[1]);
SELECT * FROM public.unnest(ARRAY[1], ARRAY[2]);
SELECT * FROM pg_catalog.unnest(ARRAY[1], ARRAY[2]);
SELECT * FROM generate_subscripts('{1}', 1);
SELECT * FROM generate_subscripts(1, 1);
SELECT * FROM generate_subscripts(ARRAY[1]);
