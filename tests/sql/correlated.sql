-- Subqueries that use columns of the queries around them, and ANY and ALL.

CREATE TABLE customer (id int PRIMARY KEY, name text, town text);
CREATE TABLE purchase (id int PRIMARY KEY, customer int, amount int);
INSERT INTO customer VALUES (1, 'Ada', 'Rome'), (2, 'Bo', 'Rome'), (3, 'Cy', NULL), (4, 'Di', 'Oslo');
INSERT INTO purchase VALUES (1, 1, 50), (2, 1, 20), (3, 2, NULL), (4, 4, 70), (5, NULL, 10), (6, 4, 70);

-- One value for each row
SELECT name, (SELECT count(*) FROM purchase WHERE customer = c.id) FROM customer AS c ORDER BY id;
SELECT name, (SELECT max(amount) FROM purchase p WHERE p.customer = customer.id) AS most FROM customer ORDER BY id;
SELECT id, (SELECT name FROM customer c WHERE c.id = p.customer), (SELECT p.amount + 1) FROM purchase p ORDER BY id;
SELECT name FROM customer c WHERE (SELECT sum(amount) FROM purchase WHERE customer = c.id) > 60 ORDER BY id;
SELECT id FROM purchase p WHERE amount = (SELECT max(amount) FROM purchase WHERE customer = p.customer) ORDER BY id;
SELECT name, (SELECT amount FROM purchase WHERE customer = c.id ORDER BY id DESC LIMIT 1) AS last FROM customer c ORDER BY id;

-- EXISTS and IN
SELECT name FROM customer c WHERE EXISTS (SELECT 1 FROM purchase WHERE customer = c.id) ORDER BY id;
SELECT name FROM customer c WHERE NOT EXISTS (SELECT 1 FROM purchase WHERE customer = c.id AND amount > 60) ORDER BY id;
SELECT name FROM customer c WHERE 70 IN (SELECT amount FROM purchase WHERE customer = c.id) ORDER BY id;
SELECT name FROM customer c WHERE 70 NOT IN (SELECT amount FROM purchase WHERE customer = c.id) ORDER BY id;
SELECT name, c.id IN (SELECT customer FROM purchase p WHERE p.id > c.id) AS later FROM customer c ORDER BY id;
SELECT name FROM customer c WHERE EXISTS (SELECT 1 FROM customer d WHERE d.town = c.town AND d.id <> c.id) ORDER BY id;

-- ANY, which is SOME too, and ALL. A NULL among the values can leave it open.
SELECT id FROM purchase WHERE amount = ANY (SELECT amount FROM purchase WHERE id > 4) ORDER BY id;
SELECT id FROM purchase WHERE amount >= ALL (SELECT amount FROM purchase WHERE amount IS NOT NULL) ORDER BY id;
SELECT id, amount < SOME (SELECT amount FROM purchase q WHERE q.customer = p.customer) AS less,
    amount >= ALL (SELECT amount FROM purchase q WHERE q.customer = p.customer) AS most FROM purchase p ORDER BY id;
SELECT 2 < ANY (SELECT 1), 2 <> ALL (SELECT 1), 2 <> ANY (VALUES (2), (3)), 2 = ALL (VALUES (2), (3)), 2 > ANY ((SELECT 1));
SELECT 1 < ANY (SELECT NULL::int), 1 < ANY (SELECT 1 WHERE false), 1 < ALL (SELECT NULL::int), 1 < ALL (SELECT 1 WHERE false);
SELECT 1 < ALL (SELECT 1), 1 <= ALL (SELECT 1), 1 > ALL (SELECT 1), 1 >= ALL (SELECT 1), 1 < ANY (SELECT 1), 1 >= ANY (SELECT 1);
SELECT NULL = ANY (SELECT 1), NULL = ANY (SELECT 1 WHERE false), 1 = ANY (VALUES (1), (NULL)), 1 <> ALL (VALUES (1), (NULL));
SELECT 1 = ANY (SELECT 1) = true, NOT 1 = ANY (SELECT 1), 1 + 1 <= ALL (SELECT 2) AND true, 'b' > ANY (SELECT 'a');
SELECT 1 = ANY (SELECT 1.0::float8), '2024-01-01' >= ALL (SELECT current_date - 100000);

-- A name means a column of the nearest query that has one. Each query hands on what those inside of it need.
SELECT name, (SELECT (SELECT c.town || count(*) FROM purchase p WHERE p.customer = c.id)) FROM customer c ORDER BY id;
SELECT id, (SELECT count(*) FROM purchase p WHERE p.customer = c.id
    AND EXISTS (SELECT 1 FROM purchase q WHERE q.customer = c.id AND q.id <> p.id AND q.amount >= p.amount)) FROM customer c ORDER BY id;
SELECT id, (SELECT max(id) FROM purchase WHERE id = customer.id) AS own, (SELECT town) FROM customer ORDER BY id;
SELECT c.id, d.id FROM customer c JOIN customer d ON d.id = (SELECT max(id) FROM purchase WHERE customer = c.id) - 2 ORDER BY 1;
SELECT c.id, p.id FROM customer c LEFT JOIN purchase p ON p.customer = c.id
    AND p.id = (SELECT min(id) FROM purchase WHERE customer = c.id) ORDER BY 1;

-- What a subquery can be
SELECT id, (SELECT sum(n) FROM (SELECT amount + c.id AS n FROM purchase WHERE customer = c.id) AS x) FROM customer c ORDER BY id;
SELECT id, (SELECT count(*) FROM (SELECT c.id UNION SELECT 1 UNION ALL SELECT id FROM purchase WHERE id = c.id) AS x)
    FROM customer c ORDER BY id;
SELECT id, (SELECT max(column1) FROM (VALUES (c.id), (2)) AS x) AS most FROM customer c ORDER BY id;
SELECT id, (SELECT sum(n) FROM generate_series(1, c.id) AS n) AS sum FROM customer c ORDER BY id;
SELECT id, (SELECT count(*) FROM purchase p JOIN customer d ON d.id = p.customer AND d.town = c.town) FROM customer c ORDER BY id;
SELECT id, (SELECT count(d.id) FROM purchase p LEFT JOIN customer d ON d.id = p.customer AND d.id > c.id) FROM customer c ORDER BY id;
SELECT id, (SELECT count(*) FROM purchase p LEFT JOIN customer d ON d.id = p.customer WHERE d.id IS NULL OR d.id = c.id)
    FROM customer c ORDER BY id;
SELECT id, (SELECT id FROM purchase ORDER BY id LIMIT 1 OFFSET c.id) AS next FROM customer c ORDER BY id;
SELECT id, (SELECT count(*) FROM purchase HAVING c.id > 2), (SELECT 1 WHERE c.id = 1) FROM customer c ORDER BY id;
SELECT id, (SELECT DISTINCT amount FROM purchase WHERE customer = c.id AND amount = 70) FROM customer c ORDER BY id;

-- In the other clauses
SELECT count(*), sum((SELECT count(*) FROM purchase WHERE customer = c.id)) FROM customer c;
SELECT id FROM customer c ORDER BY (SELECT sum(amount) FROM purchase WHERE customer = c.id) DESC, id;
SELECT DISTINCT (SELECT count(*) FROM purchase WHERE customer = c.id) AS n FROM customer c ORDER BY n;
SELECT (SELECT count(*) FROM purchase WHERE customer = c.id) AS n, count(*) FROM customer c GROUP BY n ORDER BY n;
SELECT town, (SELECT count(*) FROM customer d WHERE d.town = c.town) FROM customer c GROUP BY town ORDER BY town;
SELECT town FROM customer c GROUP BY town HAVING count(*) > (SELECT count(*) FROM purchase WHERE amount > 60 AND c.town = 'Rome')
    ORDER BY town;
SELECT id, (SELECT c.name) FROM customer c GROUP BY id ORDER BY id;
SELECT id FROM customer c WHERE id IN (SELECT customer FROM purchase WHERE amount > $1 AND customer = c.id) ORDER BY id \bind 30 \g
SELECT id, $1 = ANY (SELECT amount FROM purchase WHERE customer = c.id) AS has FROM customer c ORDER BY id \bind 20 \g

-- 1.0 and 1.00 are equal and still two values.
CREATE TABLE price (id int, amount numeric);
INSERT INTO price VALUES (1, 1.0), (2, 1.00), (3, 2.5), (4, NULL);
SELECT id, (SELECT p.amount::text), (SELECT count(*) FROM price AS q WHERE q.amount = p.amount) AS same,
    1.000 = ANY (SELECT amount FROM price AS q WHERE q.id <> p.id) AS one,
    amount >= ALL (SELECT amount FROM price AS q WHERE q.id < p.id) AS most FROM price AS p ORDER BY id;

-- Many rows: first an index is asked, and then all rows are kept by their values.
CREATE TABLE many (id int PRIMARY KEY, part int, note text);
INSERT INTO many SELECT n, nullif(n % 1500, 7), 'note ' || n FROM generate_series(1, 4000) AS n;
SELECT count(*) FROM many m WHERE EXISTS (SELECT 1 FROM many WHERE id = m.part);
SELECT count(*) FROM many m WHERE id = (SELECT max(id) FROM many WHERE part = m.part);
SELECT sum(n), max(n), count(*) FROM (SELECT (SELECT count(*) FROM many WHERE part = m.id AND id > m.id) AS n FROM many m) AS x;
SELECT count(*) FROM many m WHERE part NOT IN (SELECT id FROM many WHERE id = m.part);
SELECT max(note) FROM many m WHERE note < ALL (SELECT note FROM many WHERE part = m.part AND id <> m.id);
CREATE INDEX ON many (part, id);
SELECT sum((SELECT id FROM many WHERE part = m.part ORDER BY id DESC LIMIT 1)) FROM many m;
SELECT count(*) FROM many m WHERE id = (SELECT min(id) FROM many WHERE part = m.part);

-- A statement that writes asks before it writes, so its subqueries see the rows from before it.
UPDATE purchase p SET amount = (SELECT sum(amount) FROM purchase WHERE customer = p.customer) RETURNING id, amount;
UPDATE purchase p SET amount = amount + 1 WHERE EXISTS (SELECT 1 FROM purchase WHERE amount = p.amount AND id <> p.id)
    RETURNING id, (SELECT count(*) FROM purchase q WHERE q.amount = p.amount) AS before;
DELETE FROM purchase p WHERE id = (SELECT max(id) FROM purchase WHERE customer = p.customer) AND id > 3
    RETURNING id, (SELECT count(*) FROM purchase q WHERE q.customer = p.customer) AS before;
DELETE FROM purchase p WHERE NOT EXISTS (SELECT 1 FROM purchase WHERE customer = p.customer AND id <> p.id);
SELECT * FROM purchase ORDER BY id;
INSERT INTO purchase SELECT id + 10, id, (SELECT count(*) FROM purchase WHERE customer = c.id) FROM customer c
    ORDER BY id RETURNING *, (SELECT count(*) FROM purchase p WHERE p.customer = purchase.customer) AS before;
INSERT INTO purchase AS it VALUES (11, 1, 5), (12, 3, 5), (13, 3, 5) ON CONFLICT (id) DO UPDATE
    SET amount = (SELECT max(amount) FROM purchase p WHERE p.customer = excluded.customer) + it.amount
    WHERE EXISTS (SELECT 1 FROM customer WHERE id = it.id - 10 AND town IS NOT NULL)
    RETURNING *, (SELECT name FROM customer WHERE id = it.customer);
CREATE TABLE numbered (id int GENERATED ALWAYS AS IDENTITY, n int UNIQUE);
INSERT INTO numbered (n) VALUES (5), (6), (7) RETURNING id, n, (SELECT count(*) FROM customer c WHERE c.id <= numbered.id);
UPDATE numbered SET id = DEFAULT, n = (SELECT count(*) FROM numbered m WHERE m.n < numbered.n) RETURNING *;
SELECT * FROM numbered ORDER BY n;

-- An error in a subquery only counts for a row that asks for it.
SELECT id, (SELECT id FROM purchase WHERE customer = c.id) FROM customer c WHERE id = 2;
SELECT id, (SELECT id FROM purchase WHERE customer > c.id) FROM customer c WHERE id < 3 ORDER BY id;
SELECT id, CASE WHEN id = 4 THEN (SELECT 1 / (c.id - 4)) END FROM customer c WHERE id < 4 ORDER BY id;
SELECT id, (SELECT 1 / (c.id - 4)) FROM customer c;
UPDATE customer c SET id = (SELECT id FROM purchase WHERE customer = c.id);
DELETE FROM customer c WHERE id = (SELECT customer FROM purchase WHERE amount > c.id);
SELECT count(*) FROM customer;

-- Names
SELECT id FROM customer c WHERE id = (SELECT nothing FROM purchase);
SELECT id FROM customer c WHERE id = (SELECT c.nothing FROM purchase);
SELECT id FROM customer c WHERE id = (SELECT d.id FROM purchase);
SELECT id FROM customer c WHERE id = (SELECT customer.id FROM purchase);
SELECT id FROM customer c WHERE EXISTS (SELECT 1 FROM purchase c WHERE c.nothing = 'Ada');
SELECT 1 FROM customer c, customer d WHERE EXISTS (SELECT name);
SELECT 1 FROM customer c, customer d WHERE EXISTS (SELECT id FROM purchase WHERE purchase.id = c.id AND name = 'x');
SELECT 1 FROM customer c WHERE EXISTS (SELECT 1 FROM purchase WHERE customer = c.name);
INSERT INTO purchase VALUES (20, 1, 1) RETURNING (SELECT excluded.id);

-- Groups
SELECT town, (SELECT count(*) FROM purchase WHERE customer = c.id) FROM customer c GROUP BY town;
SELECT town || '', (SELECT c.town || '') FROM customer c GROUP BY town || '' ORDER BY 1;
SELECT id, town, (SELECT c.id) FROM customer c GROUP BY town;
SELECT count(*), (SELECT c.id) FROM customer c;
SELECT town FROM customer c GROUP BY town HAVING EXISTS (SELECT 1 FROM purchase WHERE customer = c.id);
SELECT DISTINCT town FROM customer c ORDER BY (SELECT count(*) FROM purchase WHERE customer = c.id);
SELECT (SELECT 1 FROM purchase WHERE max(purchase.id) = 1) FROM customer;
SELECT id FROM customer c LIMIT (SELECT c.id);

-- What ANY and ALL can't compare
SELECT 1 = ANY (SELECT 1, 2);
SELECT 1 = ALL (SELECT);
SELECT 1 < ANY (SELECT 'x'::text);
SELECT 1 <> ALL (SELECT 'x'::text);
SELECT 1 = ANY ((SELECT 1), 2);
SELECT 1 FROM customer WHERE id = ANY (SELECT nothing);
