-- Functions in FROM, which give one row there, or several like generate_series.
CREATE TABLE t (id int PRIMARY KEY, n int, name text);
INSERT INTO t VALUES (1, 2, 'one'), (2, 3, 'two'), (3, NULL, 'three'), (4, 0, NULL);

-- The column is called like the function, or like the alias
SELECT * FROM current_schema();
SELECT * FROM current_database();
SELECT * FROM current_schema() AS s;
SELECT s.s, s FROM current_schema() s;
SELECT s.current_schema FROM current_schema() s;
SELECT x FROM upper('a') AS t(x);
SELECT * FROM upper('a') AS t(x, y);
SELECT upper, upper.upper, upper.* FROM upper('a');
SELECT upper.x FROM upper('a');
SELECT upper FROM pg_catalog.upper('a');
SELECT pg_catalog.upper.upper FROM pg_catalog.upper('a');
SELECT * FROM public.upper('a');
SELECT * FROM public.generate_series(1, 2);
SELECT generate_series.a FROM generate_series(1, 2) AS g(a);
SELECT x IS NOT NULL AS is_there, pg_typeof(x) FROM now() AS t(x);
SELECT a + 1 AS more FROM abs(-5) a WHERE a > 3;
SELECT * FROM abs(-5) a WHERE a > 5;
SELECT upper, count(*) FROM upper('a') GROUP BY upper ORDER BY upper;
SELECT * FROM upper('a') UNION SELECT * FROM upper('b') ORDER BY 1;
SELECT * FROM random() WHERE random IS NULL;

-- What has a grammar of its own can stand there too
SELECT * FROM current_schema;
SELECT * FROM current_user WHERE false;
SELECT * FROM current_catalog AS c;
SELECT count(*) FROM current_date AS d(x), current_timestamp AS n(x) WHERE d.x <= n.x;
SELECT * FROM coalesce(1, 2);
SELECT * FROM greatest(1, 2), least(1, 2) l, nullif(1, 2);
SELECT * FROM extract(year FROM date '2020-01-01');
SELECT * FROM position('a' IN 'ba') AS p, substring('abc' FROM 2), trim(' a ') WHERE p = 2;
SELECT * FROM "current_user" ();
SELECT * FROM "current_user";
SELECT * FROM current_user();
SELECT * FROM now;
SELECT * FROM int4 '1';
SELECT * FROM exists (SELECT 1);
SELECT * FROM CASE WHEN true THEN 1 END;
SELECT * FROM 1;

-- WITH ORDINALITY gives the rows numbers
SELECT * FROM length('abc') WITH ORDINALITY;
SELECT * FROM length('abc') WITH ORDINALITY AS l;
SELECT * FROM length('abc') WITH ORDINALITY AS l(a, b);
SELECT * FROM length('abc') WITH ORDINALITY AS l(a, b, c);
SELECT g, ordinality, g.ordinality * 2 AS twice FROM generate_series(5, 7) WITH ORDINALITY AS g;
SELECT * FROM generate_series(7, 1, -2) WITH ORDINALITY AS g(v, n) WHERE v < 6 ORDER BY n DESC LIMIT 2;
SELECT pg_typeof(ordinality) FROM generate_series(5, 7) WITH ORDINALITY LIMIT 1;
SELECT * FROM t WITH ORDINALITY;

-- Beside tables
SELECT id, s FROM t, current_schema() s ORDER BY id;
SELECT id, a FROM t LEFT JOIN abs(-2) AS a ON a = n ORDER BY id;
SELECT id, a FROM abs(-2) AS a LEFT JOIN t ON a = n ORDER BY id;
SELECT id, a FROM t JOIN abs(-2) AS a ON a = n;
SELECT * FROM abs(-2), abs(-3);
SELECT * FROM abs(-2) a, upper('x') a;
SELECT count(DISTINCT r) FROM t, random() AS r;

-- With what stands on their left
SELECT id, a FROM t, abs(n - 3) AS a ORDER BY id;
SELECT id, g FROM t, generate_series(1, t.n) AS g ORDER BY id, g;
SELECT id, g, i FROM t, generate_series(n, 1, -1) WITH ORDINALITY AS g(g, i) WHERE i < 3 ORDER BY id, i;
SELECT id, g FROM t LEFT JOIN generate_series(1, n) AS g ON g > 1 ORDER BY id, g;
SELECT id, g FROM t LEFT JOIN generate_series(1, n) AS g ON true WHERE g IS NULL OR g > 2 ORDER BY id;
SELECT a.id, b.id AS other, s FROM t a JOIN t b ON a.n = b.id, concat(a.name, b.name) s WHERE s <> 'one' ORDER BY 1;
SELECT a, b, c FROM generate_series(1, 2) a, generate_series(a, 2) b, generate_series(a, b) c ORDER BY 1, 2, 3;
SELECT id, u FROM t, LATERAL upper(name) AS u WHERE u = 'TWO';
SELECT id, count(g), sum(g) FROM t LEFT JOIN generate_series(1, n) g ON true GROUP BY id ORDER BY id;
SELECT * FROM abs(t.n), t;
SELECT * FROM t, abs(nothing);
SELECT * FROM t JOIN abs(id) ON abs = u.id;
SELECT * FROM LATERAL t;

-- With what stands around a subquery
SELECT id FROM t WHERE EXISTS (SELECT 1 FROM abs(t.n) AS a WHERE a = 2);
SELECT id, (SELECT a FROM abs(t.n) AS a) AS a, (SELECT count(*) FROM generate_series(1, t.n)) FROM t ORDER BY id;
SELECT id, (SELECT sum(b.n + g) FROM t b, generate_series(b.id, a.id) g WHERE b.n > 0) FROM t a ORDER BY id;
UPDATE t SET n = (SELECT max(g) FROM generate_series(1, t.id) AS g) WHERE n IS NULL RETURNING *;
INSERT INTO t SELECT g, a FROM generate_series(5, 6) AS g, abs(g - 10) AS a RETURNING *;
DELETE FROM t WHERE id IN (SELECT * FROM abs(-6)) RETURNING id;
DELETE FROM abs(-7);

-- Errors
SELECT * FROM count(*);
SELECT * FROM abs(sum(1));
SELECT * FROM sum(DISTINCT 1);
SELECT * FROM upper(DISTINCT 'a');
SELECT * FROM generate_series(DISTINCT 1, 2);
SELECT * FROM upper(*);
SELECT * FROM upper();
SELECT * FROM upper(1);
SELECT * FROM nothing(1, 'a');
SELECT * FROM pg_catalog.nothing();
SELECT * FROM abs('a');
SELECT * FROM abs(1 / 0);
SELECT * FROM t, abs(1 / n) ORDER BY id;
SELECT * FROM generate_series(1, 2, 0);
SELECT * FROM generate_series('a', 2);
SELECT * FROM lower(x) AS x;

PREPARE called (int) AS SELECT * FROM abs($1) AS a, generate_series(a, $1) AS b;
EXECUTE called(2);
EXECUTE called(-2);
