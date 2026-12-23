-- Every type has an array. Its text has braces, and quotes where an entry could be taken for something else.
SELECT '{}'::int[], '{1,2,3}'::int[], '{NULL,2}'::int[], '[0:1]={1,2}'::int[], '{{1,2},{3,4}}'::int[], ' { 1 , null } '::bigint[];
SELECT '{a,"b c",NULL,"NULL","",\\,"\"",{}'::text[];
SELECT '{a,"b c",NULL,"NULL","","\\","\"","{"}'::text[], '{a b , c}'::varchar[], '{ü,日本}'::text[], E'{a\\\\b}'::text[];
SELECT '{t,f,yes}'::bool[], '{1.50,1e3,NaN}'::numeric[], '{0.1,Infinity}'::float8[], '{0.1}'::real[], '{1,-2}'::smallint[], '{ab,c}'::char(3)[], '{ab,c}'::bpchar[],
  '{2026-12-23,infinity}'::date[], '{2026-12-23 10:00}'::timestamp[], '{2026-12-23 10:00+01}'::timestamptz[], '{public}'::name[],
  '{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}'::uuid[], '{"\\x00ff",abc}'::bytea[];
SELECT pg_typeof('{1}'::int4[]), pg_typeof('{a}'::varchar(3)[]), pg_typeof('{1}'::numeric(5, 2)[]), pg_typeof('{a}'::char(3)[]), pg_typeof('{a}'::bpchar[]), pg_typeof('{}'::timestamptz[]);
SELECT '{1}'::int array, '{1}'::int array[3], '{{1,2}}'::int[3][3], '{1}'::pg_catalog.int4[], '{1.5}'::double precision[], CAST('{x}' AS character varying(5)[]);

-- What is no array, and what isn't one of its entries
SELECT '{{1},{2,3}}'::int[];
SELECT '{1,}'::int[];
SELECT 'oops'::int[];
SELECT '{1,2'::int[];
SELECT '{1,x}'::int[];
SELECT '{1}2'::int[];
SELECT '[1:2]={1,2,3}'::int[];
SELECT '{99999}'::smallint[];
SELECT '{{{{{{{1}}}}}}}'::int[];
SELECT '{1}'::nosuch[];
SELECT '{1}'::int[-1];

-- An entry gets the length and the scale of the type, and a cast goes from entry to entry.
SELECT '{abcdef,NULL}'::varchar(3)[], '{1.005,2}'::numeric(10, 2)[], '{1.5,-2.5}'::numeric[]::int[], '{1,0}'::int[]::text[], '{t,f}'::bool[]::text[], '{1,2}'::int[]::bigint[]::numeric(5, 1)[];
SELECT '{{1,NULL},{3,4}}'::int[]::text[], '[2:3]={1,2}'::int[]::float8[], '{2026-12-23}'::date[]::timestamp[], '{1,2}'::int[]::text, '{1,2}'::int[]::text::int[];
SELECT '{12345}'::numeric(5, 2)[];
SELECT '{70000}'::int[]::smallint[];
SELECT '{1}'::int[]::date[];
SELECT '{1}'::int[]::int;
SELECT 1::int[];
SELECT '{a}'::text[]::int[];

-- Columns: what goes in, what is refused, and the defaults
CREATE TABLE post (id int PRIMARY KEY, tags text[] DEFAULT '{}', votes int[], prices numeric(8, 2)[], codes varchar(3)[], days date array);
INSERT INTO post VALUES (1, '{sql,db}', '{3,1,2}', '{1.005,2}', '{ab,cde}', '{2026-12-23,NULL}'), (2, '{"a b"}', NULL, NULL, '{}', '{}'),
  (3, NULL, '{}', '{{1,2},{3,4}}', NULL, NULL), (4, DEFAULT, '[0:1]={5,NULL}', '{}', '{NULL}', '{infinity}');
SELECT * FROM post ORDER BY id;
INSERT INTO post (id, codes) VALUES (5, '{abcd}');
INSERT INTO post (id, codes) VALUES (5, '{"abc  "}') RETURNING codes;
INSERT INTO post (id, votes) VALUES (6, '{1,b}');
INSERT INTO post (id, votes) VALUES (6, '{1,b}'::text[]);
INSERT INTO post (id, votes) VALUES (6, 7);
INSERT INTO post (id, votes, tags) VALUES (6, '{1.5,2}'::numeric[], '{1,2}'::int[]) RETURNING votes, tags;
UPDATE post SET tags = '{x}', votes = NULL WHERE id = 6 RETURNING tags, votes;
DELETE FROM post WHERE id > 4;
CREATE TABLE wrong (a serial[]);
CREATE TABLE wrong (a nosuch[]);
CREATE TABLE wrong (a varchar(0)[]);
CREATE TABLE wrong (a int[] GENERATED ALWAYS AS IDENTITY);

-- Arrays compare entry by entry, and a NULL is the largest. Then the longer one is larger, and the one with more dimensions.
CREATE TABLE list (a int[]);
INSERT INTO list VALUES ('{}'), ('{1}'), ('{1,2}'), ('{1,NULL}'), ('{2}'), ('{NULL}'), (NULL), ('[0:1]={1,2}'), ('{{1,2}}'), ('{{1},{2}}'), ('{-1,5}'), ('{1,2,-3}');
SELECT a FROM list ORDER BY a;
SELECT a FROM list ORDER BY a DESC LIMIT 4;
SELECT a FROM list WHERE a = '{1,2}' OR a > '{1,2,3}' ORDER BY a;
SELECT a FROM list WHERE a < '{1}' OR a IN ('{2}', '{NULL}') OR a BETWEEN '{1,2,-4}' AND '{1,2,0}' ORDER BY a;
SELECT '{1,2}'::int[] = '{1,2}', '{1,NULL}'::int[] = '{1,NULL}', '{1}'::int[] <> '{2}', '{1}'::int[] IS DISTINCT FROM NULL, '{a}'::text[] < '{B}', '{a}'::varchar(3)[] = '{a}'::text[];
SELECT '{1.0}'::numeric[] = '{1.00}', '{1.0}'::numeric[]::text, '{"a "}'::bpchar[] = '{a}', '{"a "}'::char(2)[] = '{a}'::char(3)[], '{0}'::float8[] = '{-0}', '{NaN}'::float8[] = '{NaN}';
SELECT greatest('{1}'::int[], '{1,0}'), least('{1}'::int[], '{NULL}'), coalesce(NULL, '{3}'::int[]), nullif('{3}'::int[], '{3}'), CASE '{3}'::int[] WHEN '{3}' THEN 'same' END;
SELECT count(*), count(a), count(DISTINCT a), min(a), max(a) FROM list;
SELECT DISTINCT p.n FROM (VALUES ('{1.0,2}'::numeric[]), ('{1.00,2.0}'), ('{1,2,0}')) AS p (n) ORDER BY n;
SELECT n, count(*) FROM (VALUES ('{1.0,2}'::numeric[]), ('{1.00,2.0}'), ('{1,2,0}')) AS p (n) GROUP BY n ORDER BY n;
SELECT '{1}'::int[] UNION SELECT '{1}' UNION ALL SELECT NULL ORDER BY 1;
SELECT x.a, y.a FROM list AS x JOIN list AS y ON x.a = y.a WHERE x.a > '{2}';
SELECT '{1}'::int[] = '{1}'::bigint[];
SELECT '{1}'::int[] = 1;
SELECT '{1}'::int[] UNION SELECT '{a}'::text[];
SELECT '{1}'::int[] UNION SELECT 1;
SELECT CASE WHEN true THEN '{1}'::int[] ELSE '{1}'::bigint[] END;
SELECT '{1}'::int[] + 1;
SELECT sum(a) FROM list;
SELECT length('{1}'::int[]);
SELECT NOT '{t}'::bool[];

-- They can be a key and have an index.
CREATE TABLE route (path int[] PRIMARY KEY, name text[] UNIQUE);
INSERT INTO route VALUES ('{1,2}', '{a}'), ('{1}', '{b}'), ('{1,2,3}', NULL), ('{}', NULL), ('{2}', '{NULL}');
INSERT INTO route VALUES ('{1,2}', '{c}');
INSERT INTO route VALUES ('{1,2}', '{c}') ON CONFLICT (path) DO UPDATE SET name = excluded.name RETURNING *;
INSERT INTO route VALUES ('{7}', '{NULL}');
INSERT INTO route VALUES (NULL, '{d}');
SELECT * FROM route WHERE path >= '{1}' AND path < '{2}' ORDER BY path;
SELECT path FROM route ORDER BY path DESC LIMIT 2;
CREATE INDEX ON post (tags, id);
SELECT id FROM post WHERE tags = '{sql,db}';

-- Another type for a column, and other places where a type can stand
ALTER TABLE list ADD COLUMN b text[] NOT NULL DEFAULT '{x}';
ALTER TABLE list ALTER COLUMN a TYPE bigint[];
SELECT a, pg_typeof(a), b FROM list WHERE a = '{1}';
ALTER TABLE list ALTER a TYPE text;
SELECT a FROM list WHERE a LIKE '{1,2%' ORDER BY a;
ALTER TABLE list ALTER a TYPE int[];
ALTER TABLE list ALTER a TYPE int[] USING a::int[], ADD CHECK (a <> '{7}');
INSERT INTO list VALUES ('{7}');
SELECT max(a) FROM list;
CREATE TABLE copy AS SELECT id, tags, prices FROM post WHERE id = 1;
SELECT *, pg_typeof(tags), pg_typeof(prices) FROM copy;
PREPARE find (text[], int array) AS SELECT id FROM post WHERE tags = $1 OR votes = $2 ORDER BY id;
EXECUTE find ('{sql,db}', '[0:1]={5,NULL}');
EXECUTE find ('{sql,db', NULL);
EXECUTE find (1, NULL);
PREPARE put AS INSERT INTO post (id, votes) VALUES ($1, $2) RETURNING votes;
EXECUTE put (8, '{8}');
SELECT 'n: ' || '{1}'::int[]::text, concat('{1,2}'::int[], '-', '{t}'::bool[]), count(*) FROM post WHERE votes IS NOT NULL GROUP BY 1;

-- ANY and ALL compare with each entry, and a NULL among them can leave the answer open.
CREATE TABLE city (id int PRIMARY KEY, small smallint, big bigint, name text, code varchar(5), land char(3), tags text[], near int[], since date, seen timestamptz, size real);
INSERT INTO city VALUES (1, 1, 1, 'Bonn', 'a', 'DE', '{a,b}', '{1,2}', '2026-01-01', '2026-01-01', 1.1), (2, 2, 2, 'Oslo', 'b', 'NO', '{b,NULL}', NULL, '2026-01-02', '2026-01-02', 2.2),
  (3, NULL, 3, NULL, NULL, NULL, '{}', '{3}', NULL, NULL, NULL), (4, 4, 4, 'Rome', 'c ', 'IT', NULL, '{{1,4},{5,NULL}}', '2026-01-04', '2026-01-04', 4.5);
SELECT id FROM city WHERE id = ANY ('{3,1,7,1}') ORDER BY id;
SELECT id FROM city WHERE id <> ALL ('{3,1,7,1}') ORDER BY id;
SELECT id, id = ANY (near), id <> ALL (near), id < ALL (near), id >= ANY (near), 'b' = ANY (tags), 'b' <> ALL (tags), 'c' = ANY (tags) FROM city ORDER BY id;
SELECT 1 = ANY (NULL::int[]), 1 <> ALL (NULL), NULL = ANY ('{}'::int[]), NULL <> ALL ('{1}'::int[]), 1 = ANY ('{NULL}'), 1 = ANY ('{1,NULL}'), 1 <> ALL ('{2,NULL}'), NULL <> ALL ('{}'::int[]);
SELECT 1 = SOME ('{{1,2},{3,4}}'::int[]), NOT 1 = ANY ('{1,2}'), -1 = ANY ('{-1}'), 1 + 1 = ANY ('{2}'), 1 = ANY ('{1}') = true, 2 = ALL ('{2,2}') IS TRUE, 'x' = ANY ('{x}');
SELECT id FROM city WHERE name = ANY ('{Oslo,"Bonn "}') OR code = ANY ('{a}'::text[]) ORDER BY id;
SELECT id FROM city WHERE land = ANY ('{"DE  ",NO}') ORDER BY id;
SELECT id FROM city WHERE land = ANY ('{"DE  ",NO}'::text[]) OR name = ANY ('{"Rome  "}'::char(6)[]) ORDER BY id;
SELECT id FROM city WHERE small = ANY ('{1,99999}'::int[]) OR big = ANY ('{2}'::smallint[]) OR id = ANY ('{3.0,1.5}'::numeric[]) ORDER BY id;
SELECT id FROM city WHERE size = ANY ('{1.1,4.5}'::real[]) ORDER BY id;
SELECT id FROM city WHERE size = ANY ('{1.1,4.5}'::float8[]) ORDER BY id;
SELECT id FROM city WHERE seen = ANY ('{5874897-12-31,2026-01-01}'::date[]) OR since > ALL ('{2026-01-02 12:00}'::timestamp[]) ORDER BY id;
SELECT id FROM city WHERE id = ANY (SELECT 1) OR id = ANY ((VALUES (3), (4))) OR id = ANY ((SELECT near FROM city WHERE id = 1)::int[]) ORDER BY id;
SELECT c.id, d.id FROM city AS c JOIN city AS d ON d.id = ANY (c.near) ORDER BY 1, 2;
SELECT id FROM city WHERE EXISTS (SELECT FROM city AS other WHERE other.id = ANY (city.near) AND other.id <> city.id) ORDER BY id;
SELECT count(*) FROM city HAVING count(*) = ANY ('{4}');
UPDATE city SET name = 'Köln' WHERE id = ANY ('{1,3}') RETURNING id, name;
DELETE FROM city WHERE id = ANY ('{3,9}') AND name <> ALL ('{Bonn}') RETURNING id;

-- A parameter takes its type from the other side.
PREPARE few AS SELECT id, name FROM city WHERE id = ANY ($1) ORDER BY id;
EXECUTE few ('{2,4,8}');
EXECUTE few ('{2}'::smallint[]);
EXECUTE few (NULL);
EXECUTE few ('{}');
EXECUTE few ('{a}');
EXECUTE few (2);
PREPARE others AS SELECT id FROM city WHERE code = ANY ($1) OR $2 = ANY (tags) OR land = ANY ($3) OR since > ALL ($4) ORDER BY id;
EXECUTE others ('{c}', 'a', '{IT}', '{2026-01-01}');
PREPARE small (int[]) AS SELECT id FROM city WHERE big = ANY ($1::int[]) ORDER BY id;
EXECUTE small ('{1,2}');

-- A check can have a list too.
CREATE TABLE task (state text CHECK (state = ANY ('{open,done}'::text[])), level int CHECK (level <> ALL ('{0,13}')));
INSERT INTO task VALUES ('open', 1), (NULL, NULL);
INSERT INTO task VALUES ('gone', 1);
INSERT INTO task VALUES ('done', 13);

SELECT id FROM city WHERE 1 = ANY (id);
SELECT id FROM city WHERE id = ANY (tags);
SELECT id FROM city WHERE near = ANY ('{1}');
SELECT id FROM city WHERE near = ANY (near);
SELECT id FROM city WHERE id = ANY ('1,2');
SELECT id FROM city WHERE id = ANY ('{1,x}');
SELECT id FROM city WHERE small = ANY ('{1,99999}');
SELECT id FROM city WHERE id = ANY ();

-- A month and 30 days are equal here too, and look different.
CREATE TABLE pause (id int, lengths interval ARRAY DEFAULT '{1 day}', shortest interval);
INSERT INTO pause VALUES (1, ARRAY[interval '1 month', '30 days', NULL], '30 days'), (2, '{"1 day 02:03:04","-3 mons",24:00:00}', '1 day'), (3, NULL, NULL), (4, '{}', '24 hours');
INSERT INTO pause (id) VALUES (5) RETURNING *;
SELECT lengths FROM pause ORDER BY lengths DESC, id;
SELECT id FROM pause WHERE shortest = ANY (lengths) OR shortest <> ALL ('{1 month,1 day}') ORDER BY id;
SELECT ARRAY[interval '1 month'] = ARRAY[interval '30 days'], '{1 month}'::interval[] < '{31 days}', '{1 month}'::interval[] @> '{30 days}', '{1 month}'::interval[] && '{29 days}';
SELECT DISTINCT lengths FROM (VALUES (ARRAY[interval '1 month']), (ARRAY[interval '30 days'])) AS t (lengths);
SELECT array_agg(DISTINCT shortest), array_agg(shortest ORDER BY shortest, id), max(lengths) FROM pause;
SELECT array_position(ARRAY[interval '1 month', '30 days'], '30 days'), array_remove(ARRAY[interval '1 month', '30 days', '1 day'], '720:00');
SET intervalstyle = 'iso_8601';
SELECT lengths, lengths::text, lengths[1] FROM pause ORDER BY id;
RESET intervalstyle;
