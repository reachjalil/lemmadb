-- PREPARE, EXECUTE and DEALLOCATE. SQL and the protocol have the same prepared statements, by the same names.

CREATE TABLE stock (id int PRIMARY KEY, what text, pieces int);
PREPARE add (int, text, int) AS INSERT INTO stock VALUES ($1, $2, $3) RETURNING id, what;
EXECUTE add(1, 'nail', 100);
EXECUTE add (2, lower('HOOK'), 10 * 5);
EXECUTE add(1, 'nut', 1);
EXECUTE add(3, NULL, NULL);
PREPARE more AS UPDATE stock SET pieces = pieces + $2 WHERE id = $1;
EXECUTE more(2, 7);
PREPARE few AS SELECT id, what, pieces FROM stock WHERE pieces < $1 ORDER BY id;
EXECUTE few(1000);
EXECUTE few('60');
PREPARE "Drop it" AS DELETE FROM stock WHERE id = $1;
EXECUTE "Drop it"(3);
PREPARE count AS (SELECT count(*) FROM stock);
EXECUTE count;
PREPARE pairs AS VALUES (1, 'a'), (2, 'b');
EXECUTE pairs;

-- A value becomes one of the parameter's type as if it were stored in a column.
PREPARE next (int) AS SELECT $1 + 1 AS next;
EXECUTE next(41);
EXECUTE next('41');
EXECUTE next(41.5);
EXECUTE next(NULL);
EXECUTE next(1::bigint);
EXECUTE next(3000000000);
EXECUTE next('one');
EXECUTE next(true);
EXECUTE next('2024-02-29'::date);
EXECUTE next(1 / 0);

-- Its length isn't a part of the type.
PREPARE short (varchar(3), numeric(3, 1)) AS SELECT $1 AS one, $2 AS two;
EXECUTE short('longer', 12.345);

-- A parameter without a type takes one from where it stands, and one can have a type and not be used.
PREPARE open AS SELECT $1 AS any, $2::int * 2 AS twice;
EXECUTE open('x', '4');
EXECUTE open(5, 4);
PREPARE rest (int, text) AS SELECT $3::int - $1 AS rest;
EXECUTE rest(1, 'nobody looks at this one', 10);
PREPARE loose (unknown, int) AS SELECT $1 || 'x' AS one, $2 + 1 AS two;
EXECUTE loose(1.50, 1);
PREPARE none AS SELECT $2::int;
PREPARE none (nothing) AS SELECT 1;

-- As many values as parameters. Without any parameters, nobody looks at the values.
EXECUTE next;
EXECUTE next(1, 2);
EXECUTE rest(1, 'two');
EXECUTE pairs(1 / 0);
EXECUTE next();

-- No column, no query and no aggregate can be in a value.
EXECUTE next(pieces);
EXECUTE next((SELECT 1));
EXECUTE next(count(*));
EXECUTE next($1);

-- Names
EXECUTE nobody(1 / 0);
DEALLOCATE nobody;
PREPARE next AS SELECT 1;
PREPARE next AS SELECT nothing;
DEALLOCATE next;
EXECUTE next(1);
PREPARE next AS SELECT 1 AS one;
EXECUTE next;
DEALLOCATE PREPARE next;
PREPARE execute AS SELECT 2 AS two; EXECUTE execute; DEALLOCATE execute;

-- Only a query or a change can be prepared.
PREPARE t AS CREATE TABLE t (a int);
PREPARE t AS BEGIN;
PREPARE t AS EXECUTE few(1);
PREPARE t AS;
PREPARE t;
PREPARE t () AS SELECT 1;
PREPARE t SELECT 1;
PREPARE null AS SELECT 1;

-- A rollback takes back what a statement did, but not that it was prepared.
BEGIN;
EXECUTE add(4, 'bolt', 1);
PREPARE late AS SELECT count(*) FROM stock;
EXECUTE late;
SELECT 1 / 0;
EXECUTE late;
PREPARE later AS SELECT 1;
ROLLBACK;
EXECUTE late;

-- What a client has prepared in the protocol, and the other way round
SELECT $1::int + 1 AS n \parse driver
EXECUTE driver(41);
PREPARE driver AS SELECT 1;
PREPARE mine (int) AS SELECT $1 * 2 AS twice;
\bind_named mine 21 \g
BEGIN \parse begin
EXECUTE begin;
EXECUTE begin;
ROLLBACK;
SHOW timezone \parse show
EXECUTE show;

-- The table is another one later on. Then a statement either gives the same columns or none.
DROP TABLE stock;
EXECUTE few(1);
CREATE TABLE stock (pieces int, what text, id bigint);
EXECUTE few(1);
DROP TABLE stock;
CREATE TABLE stock (pieces int, what text, id int);
INSERT INTO stock VALUES (1, 'nail', 1);
EXECUTE few(1000);

-- ON CONFLICT names columns, and an index with them only has to be there once the statement runs.
CREATE TABLE rack (place int, what text);
PREPARE put (int, text) AS INSERT INTO rack VALUES ($1, $2) ON CONFLICT (place) DO UPDATE SET what = excluded.what RETURNING *;
EXECUTE put(1, 'nail');
EXPLAIN INSERT INTO rack VALUES (1, 'nail') ON CONFLICT (place) DO NOTHING;
INSERT INTO rack VALUES (1, 'nail') ON CONFLICT (place) DO UPDATE SET what = excluded.which;
CREATE UNIQUE INDEX ON rack (place);
EXECUTE put(1, 'nail');
EXECUTE put(1, 'bolt');

DEALLOCATE ALL;
EXECUTE few(1);
PREPARE few AS SELECT 1;
DISCARD ALL;
EXECUTE few;
