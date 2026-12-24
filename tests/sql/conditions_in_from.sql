-- Conditions about a query in FROM go into it, as if they stood there. That mustn't change an answer.
CREATE TABLE person (id int PRIMARY KEY, name text, team int, weight numeric);
CREATE TABLE role (id int PRIMARY KEY, name text, level int);
CREATE TABLE person_role (person_id int, role_id int, since date, PRIMARY KEY (person_id, role_id));
INSERT INTO person SELECT n, 'person ' || n, n % 3, CASE WHEN n % 2 = 0 THEN 1.0 ELSE 1.00 END FROM generate_series(1, 6) AS n;
INSERT INTO person VALUES (7, NULL, NULL, NULL);
INSERT INTO role VALUES (1, 'admin', 3), (2, 'reader', 1), (3, 'writer', 2), (4, 'nobody', NULL);
INSERT INTO person_role VALUES (1, 1, '2026-01-01'), (1, 2, '2026-02-01'), (2, 2, NULL), (3, 3, '2026-03-01'), (4, 1, NULL), (9, 2, NULL);

-- Joins in parentheses, and the same as a query with an alias
SELECT p.name, r.name FROM person p LEFT JOIN (person_role pr JOIN role r ON r.id = pr.role_id) ON pr.person_id = p.id WHERE p.id = 1 ORDER BY 2;
SELECT p.name, r.name FROM person p LEFT JOIN (person_role pr JOIN role r ON r.id = pr.role_id) ON pr.person_id = p.id ORDER BY p.id, 2;
SELECT p.name, r.name FROM person p LEFT JOIN (person_role pr JOIN role r ON r.id = pr.role_id AND r.level > 1) ON pr.person_id = p.id ORDER BY p.id, 2;
SELECT p.name, r.name FROM person p LEFT JOIN (person_role pr LEFT JOIN role r ON r.id = pr.role_id AND r.level > 1) ON pr.person_id = p.id ORDER BY p.id, 2;
SELECT p.name, r.name FROM person p LEFT JOIN (person_role pr LEFT JOIN role r ON r.id = pr.role_id AND r.level > 1) ON pr.person_id = p.id AND r.id IS NULL ORDER BY p.id, 2;
SELECT p.name, r.name FROM person p LEFT JOIN (person_role pr FULL JOIN role r ON r.id = pr.role_id) ON pr.person_id = p.id ORDER BY p.id, 2;
SELECT p.name, r.name FROM person_role pr JOIN role r ON r.id = pr.role_id RIGHT JOIN person p ON pr.person_id = p.id AND r.level > p.team ORDER BY p.id, 2;
SELECT p.name, s.* FROM person p LEFT JOIN (SELECT pr.person_id, r.name AS role FROM person_role pr JOIN role r ON pr.role_id = r.id) AS s ON p.id = s.person_id ORDER BY p.id, 3;
SELECT p.name, s.* FROM person p JOIN (SELECT pr.person_id, r.name AS role FROM person_role pr JOIN role r ON pr.role_id = r.id) AS s ON p.id = s.person_id AND s.role <> 'admin' ORDER BY p.id, 3;
SELECT p.name, s.* FROM person p LEFT JOIN (SELECT pr.person_id, r.name AS role FROM person_role pr JOIN role r ON pr.role_id = r.id) AS s ON p.id = s.person_id AND s.role <> 'admin' ORDER BY p.id, 3;
SELECT p.name, s.* FROM person p LEFT JOIN (SELECT pr.person_id, r.name AS role FROM person_role pr JOIN role r ON pr.role_id = r.id) AS s ON p.id = s.person_id WHERE s.role IS NULL ORDER BY p.id;
SELECT p.name, s.* FROM person p FULL JOIN (SELECT pr.person_id, r.name AS role FROM person_role pr JOIN role r ON pr.role_id = r.id) AS s ON p.id = s.person_id ORDER BY p.id, 2, 3;
SELECT p.id, q.id FROM person p LEFT JOIN (person q JOIN role r ON r.id = q.id) ON q.id = p.team ORDER BY 1;
SELECT p.id, q.id, r.id FROM person p LEFT JOIN (person q JOIN role r ON r.level = q.team) ON q.id = p.team AND r.id > p.id ORDER BY 1, 3;

-- One table, in a query of a query
SELECT * FROM (SELECT * FROM person) AS x WHERE id = 3;
SELECT * FROM (SELECT name AS n, id AS i FROM person WHERE team > 0) AS x WHERE i IN (1, 3, 5) ORDER BY i;
SELECT * FROM (SELECT * FROM (SELECT id + 1 AS next, id FROM person) AS y WHERE next < 5) AS x WHERE id > 1 AND next <> 4 ORDER BY id;
SELECT * FROM (SELECT id, 6 / id AS part FROM person WHERE id > 0) AS x WHERE part = 2 ORDER BY id;
SELECT * FROM (SELECT * FROM person ORDER BY id DESC) AS x WHERE team = 1 LIMIT 1;
SELECT * FROM (SELECT * FROM person ORDER BY id DESC) AS x LIMIT 2;
SELECT * FROM (SELECT * FROM person ORDER BY id DESC) AS x LIMIT 2 OFFSET 1;
SELECT count(*) FROM (SELECT * FROM person) AS x WHERE EXISTS (SELECT 1 FROM person_role WHERE person_id = x.id);
SELECT id FROM (SELECT * FROM person) AS x WHERE id = (SELECT max(person_id) FROM person_role WHERE person_id < 5);
SELECT id FROM (SELECT * FROM person) AS x WHERE false;
SELECT p.id, x.id FROM person p LEFT JOIN (SELECT * FROM person) AS x ON false WHERE p.id < 3 ORDER BY 1;
SELECT p.id, x.id FROM person p LEFT JOIN (SELECT * FROM person) AS x ON x.id = 2 WHERE p.id < 3 ORDER BY 1;
SELECT p.id, x.id FROM person p LEFT JOIN (SELECT * FROM person) AS x ON x.id = p.id + 1 WHERE x.id = 3 OR x.id IS NULL ORDER BY 1;
SELECT * FROM (SELECT 1 AS one) AS x WHERE one = 1;
SELECT * FROM (SELECT 1 AS one) AS x WHERE one = 2;
SELECT * FROM (SELECT * FROM (VALUES (1, 'a'), (2, 'b')) AS v (n, s)) AS x WHERE n = 2;
SELECT * FROM (SELECT id FROM person UNION ALL SELECT id FROM role) AS x WHERE id = 2;
SELECT * FROM (SELECT n FROM generate_series(1, 5) AS n) AS x WHERE n > 3;
WITH w AS (SELECT * FROM person) SELECT id FROM (SELECT * FROM w) AS x WHERE id = 4;

-- A view is such a query too, and one can read another.
CREATE VIEW roles AS SELECT pr.person_id, r.name AS role, pr.since FROM person_role pr JOIN role r ON r.id = pr.role_id;
CREATE VIEW named AS SELECT p.id, p.name, s.role FROM person p LEFT JOIN roles s ON s.person_id = p.id;
CREATE VIEW again AS SELECT role, id AS who FROM named WHERE id < 5;
CREATE VIEW teams AS SELECT team, count(*) AS n FROM person GROUP BY team;
SELECT * FROM named WHERE id = 1 ORDER BY role;
SELECT * FROM named WHERE role IS NULL ORDER BY id;
SELECT * FROM named n WHERE n.id < 3 AND n.role <> 'admin' ORDER BY id;
SELECT * FROM again WHERE who = 1 OR who = 5 OR role = 'writer' ORDER BY who, role;
SELECT p.id, a.* FROM person p LEFT JOIN again a ON a.who = p.id AND a.role > 'b' ORDER BY p.id, role;
SELECT t.*, a.role FROM teams t LEFT JOIN again a ON a.who = t.n WHERE t.team = 1 ORDER BY a.role;
SELECT p.id FROM person p WHERE EXISTS (SELECT 1 FROM again a WHERE a.who = p.id AND a.role = 'reader') ORDER BY 1;

-- Where it would change what stays, a condition has to wait.
SELECT * FROM (SELECT * FROM person ORDER BY id LIMIT 2) AS x WHERE id > 1;
SELECT * FROM (SELECT * FROM person ORDER BY id OFFSET 5) AS x WHERE id <> 6;
SELECT * FROM (SELECT DISTINCT ON (team) team, id FROM person ORDER BY team, id) AS x WHERE id > 2 ORDER BY 1;
SELECT * FROM (SELECT DISTINCT team FROM person) AS x WHERE team = 1;
SELECT * FROM (SELECT team, count(*) AS n FROM person GROUP BY team) AS x WHERE n > 1 AND team = 1;
SELECT p.id, x.* FROM person p LEFT JOIN (SELECT team, count(*) AS n FROM person GROUP BY team) AS x ON x.team = p.id ORDER BY 1;
SELECT count(DISTINCT u) FROM person p LEFT JOIN (SELECT gen_random_uuid() AS u, id FROM person) AS x ON x.id = 2;

-- Rows on the left with the same values, and with NULL
SELECT p.id, x.name FROM person p LEFT JOIN (SELECT * FROM person) AS x ON x.id = p.team ORDER BY 1;
SELECT p.id, x.n FROM person p LEFT JOIN LATERAL (SELECT count(*) AS n FROM person q WHERE q.team = p.team) AS x ON true ORDER BY 1;
SELECT p.id, x.w FROM person p, LATERAL (SELECT p.weight AS w) AS x ORDER BY 1;
SELECT count(*) = count(DISTINCT x.u) FROM person p, LATERAL (SELECT gen_random_uuid() AS u WHERE p.team = 1) AS x;

-- In a subquery, which runs again and again
SELECT p.id, (SELECT string_agg(s.role, ',' ORDER BY s.role) FROM (SELECT person_id, name AS role FROM person_role JOIN role ON id = role_id) AS s WHERE s.person_id = p.id) FROM person p ORDER BY 1;
SELECT p.id, (SELECT count(r.id) FROM role t LEFT JOIN (person_role pr JOIN role r ON r.id = pr.role_id) ON pr.person_id = p.id AND r.id = t.id) FROM person p ORDER BY 1;
SELECT p.id FROM person p WHERE EXISTS (SELECT 1 FROM (SELECT * FROM person_role) AS s WHERE s.person_id = p.id AND s.role_id = 2) ORDER BY 1;
UPDATE person SET name = (SELECT s.role FROM (SELECT person_id, name AS role FROM person_role JOIN role ON id = role_id) AS s WHERE s.person_id = person.id ORDER BY 1 LIMIT 1) WHERE id < 5 RETURNING id, name;
PREPARE roles (int) AS SELECT x.role FROM (SELECT pr.person_id AS who, r.name AS role FROM person_role pr JOIN role r ON r.id = pr.role_id) AS x WHERE x.who = $1 ORDER BY 1;
EXECUTE roles (1);
EXECUTE roles (NULL);
EXECUTE roles (3);

-- What fails for some rows doesn't fail if a condition keeps those away.
CREATE TABLE fact (id int PRIMARY KEY, kind int, value text);
INSERT INTO fact VALUES (1, 1, '10'), (2, 2, 'ten'), (3, 1, '30');
SELECT * FROM (SELECT id, value::int AS n, kind FROM fact) AS x WHERE kind = 1 ORDER BY id;
SELECT * FROM (SELECT f.id, f.value::int AS n, r.name FROM fact f JOIN role r ON r.id = f.kind) AS x WHERE name = 'admin' ORDER BY id;
SELECT * FROM (SELECT id, value::int AS n, kind FROM fact) AS x WHERE n > 1;

-- An order inside, of which only the first row is wanted
SELECT p.id, (SELECT x.person_id FROM (SELECT * FROM person_role ORDER BY person_id) AS x WHERE x.person_id = p.id LIMIT 1) FROM person p WHERE p.id > 2 ORDER BY 1;
SELECT p.id, (SELECT x.role_id FROM (SELECT * FROM person_role ORDER BY person_id, role_id DESC) AS x WHERE x.person_id = p.id LIMIT 1) FROM person p ORDER BY 1;
SELECT p.id, (SELECT x.role_id FROM (SELECT * FROM person_role ORDER BY person_id, role_id DESC LIMIT 1) AS x WHERE x.person_id = p.id LIMIT 1) FROM person p ORDER BY 1;

-- Few rows are asked for one by one, and many are read at once.
CREATE TABLE item (shop int, number int, owner int, PRIMARY KEY (shop, number));
INSERT INTO item SELECT n % 3, n, n % 7 FROM generate_series(1, 3000) AS n;
CREATE TABLE sale (id int PRIMARY KEY, shop int, number int);
INSERT INTO sale SELECT n, n % 3, n FROM generate_series(1, 3100) AS n;
SELECT count(*), sum(x.number), sum(x.owner), count(x.role) FROM sale s LEFT JOIN (SELECT i.*, r.name AS role FROM item i JOIN person p ON p.id = i.owner LEFT JOIN role r ON r.id = p.id) AS x ON x.shop = s.shop AND x.number = s.number;
SELECT count(*), sum(x.number), sum(x.owner), count(x.role) FROM sale s LEFT JOIN (SELECT i.*, r.name AS role FROM item i JOIN person p ON p.id = i.owner LEFT JOIN role r ON r.id = p.id) AS x ON x.shop = s.shop AND x.number = s.number WHERE s.id < 900;
SELECT count(*), sum(x.number), sum(x.owner), count(r.name) FROM sale s LEFT JOIN (item x JOIN person p ON p.id = x.owner LEFT JOIN role r ON r.id = p.id) ON x.shop = s.shop AND x.number = s.number AND r.id = s.id % 5;
SELECT count(*), sum(x.number), sum(x.owner), count(r.name) FROM sale s LEFT JOIN (item x JOIN person p ON p.id = x.owner LEFT JOIN role r ON r.id = p.id) ON x.shop = s.shop AND x.number = s.number AND r.id = s.id % 5 WHERE s.id < 900;
SELECT count(*), sum(owner) FROM (SELECT (SELECT x.owner + y.id FROM (SELECT i.*, p.team FROM item i JOIN person p ON p.id = i.owner) AS x JOIN role y ON y.id = x.team + 1 WHERE x.shop = s.shop AND x.number = s.number) AS owner FROM sale s) AS z;
SELECT count(*) FROM sale s WHERE EXISTS (SELECT 1 FROM (SELECT * FROM (SELECT * FROM item WHERE owner > 2) AS y WHERE number > 100) AS x WHERE x.number = s.number AND x.shop = s.shop);
SELECT s.id, x.* FROM sale s JOIN (SELECT number AS n, shop AS s, owner * 2 AS twice FROM (SELECT * FROM item WHERE owner > 2) AS y WHERE number > 100) AS x ON x.n = s.number AND x.s = s.shop AND x.twice > s.shop * 4 WHERE s.id BETWEEN 195 AND 205 ORDER BY 1;
