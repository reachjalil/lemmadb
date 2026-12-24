-- What PostgreSQL says when a statement can't be understood, and where it points.

CREATE TABLE tree (id int PRIMARY KEY, kind text, height int);
INSERT INTO tree VALUES (1, 'oak', 20);

-- Syntax.
SELEC 1;
SELECT 1 +;
SELECT (1;
SELECT 1);
SELECT FROM WHERE;
SELECT 1 AS select;
INSERT INTO tree (1, 2);
CREATE TABLE (a int);
UPDATE tree height = 1;
SELECT * FROM tree WHERE;
SELECT 1 2;
SELECT a FROM tree GROUP;
SELECT 1x;

-- The place of an error counts characters, also after letters of several bytes and in a later line.
SELECT 'äöü', nothing;
SELECT id,
  kind,
  colour
FROM tree;

-- Names.
SELECT colour FROM tree;
SELECT tree.colour FROM tree;
SELECT * FROM forest;
SELECT forest.id FROM tree;
VACUUM tree, forest;
SELECT id FROM tree WHERE colour = 'green';
SELECT id FROM tree ORDER BY colour;
SELECT prune(1);
SELECT length(1, 2);
SELECT length();

-- If one or two columns are called nearly so, a hint names them.
SELECT heigt FROM tree;
SELECT t.hieght, t.kind FROM tree t;
SELECT knd FROM tree a JOIN tree b USING (id);
SELECT b.knd FROM tree a, tree b;
SELECT knd FROM tree a, tree b, tree c;
SELECT xxxheight FROM tree;
SELECT xxxxheight FROM tree;
SELECT kinder FROM tree;
SELECT kinderx FROM tree;
SELECT iid, i, idd FROM tree;
SELECT i FROM tree;
SELECT "Kind" FROM tree;
SELECT (SELECT heigt FROM (SELECT 1 AS n) AS q) FROM tree;
SELECT kin FROM (VALUES (1)) AS v (kind);
UPDATE tree SET height = hight + 1;
UPDATE tree SET hight = height + 1;
DELETE FROM tree WHERE kinds = 'oak' RETURNING id;
CREATE TABLE forest (id int, tree int CHECK (trees > 0));

-- Case folds unless there are quotes.
SELECT ID, "id", Tree.Kind FROM TREE;
SELECT "ID" FROM tree;
SELECT 1 AS Folded, 2 AS "Kept";

-- Types.
SELECT kind + 1 FROM tree;
SELECT kind = 1 FROM tree;
SELECT height = 'tall' FROM tree;
SELECT id FROM tree WHERE height;
SELECT id FROM tree WHERE 'yes';
SELECT NOT height FROM tree;
SELECT height AND true FROM tree;
SELECT -kind FROM tree;
SELECT kind::int FROM tree;
SELECT true::double precision;
SELECT '2024-01-01'::date + '2024-01-01'::date;
SELECT length(5);
SELECT kind || height, height || kind FROM tree;
SELECT height || height FROM tree;
SELECT CASE WHEN 1 THEN 2 END;
SELECT CASE height WHEN 1 THEN 'low' WHEN kind THEN 'high' END FROM tree;
SELECT kind IN (1, 2) FROM tree;
SELECT height BETWEEN 1 AND 'high' FROM tree;
SELECT id FROM tree LIMIT height;
SELECT id FROM tree LIMIT kind;

-- An error about a literal with its type points to the literal, however the type is written.
SELECT coalesce(1, date '2026-12-23');
SELECT coalesce(1, CAST('2026-12-23' AS date)), 2;
SELECT coalesce(1, '2026-12-23'::date), 2;
SELECT ARRAY[1, interval '1' day];
SELECT 1 UNION SELECT CAST(NULL AS uuid);
SELECT coalesce('x'::text, CAST(1 AS bigint));
INSERT INTO tree VALUES (4, 'fir', timestamp '2026-12-23 10:00');

-- A name that PostgreSQL would need quotes for has them in the detail too.
CREATE TABLE odd ("time" int, "My" int, plain int, PRIMARY KEY ("My", plain), UNIQUE ("time"));
INSERT INTO odd VALUES (1, 1, 1);
INSERT INTO odd VALUES (1, 2, 1);
INSERT INTO odd VALUES (2, 1, 1);
DROP TABLE odd;

-- A function is looked for before anything else is said of the call.
SELECT no_such_function(1);
SELECT no_such_function(DISTINCT kind) FROM tree;
SELECT no_such_function(no_such_column) FROM tree;
SELECT lower(*) FROM tree;
SELECT now(1);
SELECT now(*);
SELECT lower(DISTINCT kind) FROM tree;

-- The first error of a statement is the only one, and nothing of the statement stays.
INSERT INTO tree VALUES (2, 'elm', 10), (3, 'ash', 10 / 0), (1, 'oak', 10);
SELECT id, height / (height - 20) FROM tree;
SELECT count(*) FROM tree;

-- What came before the error in the same message was already answered.
SELECT 1 AS before \; SELECT 1 / 0 \; SELECT 2 AS after;

-- An empty statement is none at all.
;
SELECT 1;;
/* A comment /* in a comment */ goes on. */ SELECT 2; -- and this one ends with the line
