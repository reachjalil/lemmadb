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
