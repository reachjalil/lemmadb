-- The payload can change or be null without changing the key.
CREATE TABLE prices (shop int, code text, label text, cost int);
INSERT INTO prices VALUES (1,'a',NULL,1),(2,'a',NULL,1),(3,NULL,'sale',2),(3,NULL,'sale',2);
CREATE UNIQUE INDEX product_key ON prices (shop,code) INCLUDE (label,cost);
SELECT pg_get_indexdef(indexrelid),indisunique,indnatts,indnkeyatts,indkey,indoption FROM pg_index WHERE indexrelid='product_key'::regclass;
INSERT INTO prices VALUES (1,'a','other',2);
INSERT INTO prices VALUES (2,'a',NULL,NULL);
INSERT INTO prices VALUES (1,'b',NULL,1);
INSERT INTO prices VALUES (1,'a','sale',3) ON CONFLICT (code,shop) DO UPDATE SET label=excluded.label,cost=excluded.cost RETURNING *;
INSERT INTO prices VALUES (1,'b','offer',4) ON CONFLICT (shop,code) DO NOTHING;
INSERT INTO prices VALUES (1,'b','offer',4) ON CONFLICT (shop,code,label) DO NOTHING;
UPDATE prices SET cost=8 WHERE shop=1 AND code='b';
UPDATE prices SET code='a' WHERE shop=1 AND code='b';
SELECT * FROM prices WHERE shop=1 ORDER BY code;
SELECT * FROM prices WHERE shop=2 AND code='a' AND cost=3;
BEGIN;
DROP INDEX product_key;
INSERT INTO prices VALUES (1,'b','offer',4);
ROLLBACK;
REINDEX INDEX product_key;
ALTER TABLE prices RENAME COLUMN label TO title;
SELECT pg_get_indexdef('product_key'::regclass);
INSERT INTO prices VALUES (1,'b','offer',4);
VACUUM;
SELECT * FROM prices ORDER BY shop,code;
DROP TABLE prices;

-- A null payload must not hide a duplicate while building the index.
CREATE TABLE links (id int, label text);
INSERT INTO links VALUES (1,NULL),(1,'one');
CREATE UNIQUE INDEX link_key ON links(id) INCLUDE (label);
DELETE FROM links WHERE label='one';
CREATE UNIQUE INDEX link_key ON links(id) INCLUDE (label) NULLS NOT DISTINCT;
INSERT INTO links VALUES (NULL,'one');
INSERT INTO links VALUES (NULL,'two');
INSERT INTO links VALUES (NULL,NULL) ON CONFLICT (id) DO UPDATE SET label=excluded.label RETURNING *;
INSERT INTO links VALUES (1,'two');
SELECT * FROM links ORDER BY id;
DROP TABLE links;

-- A computed decimal comparison key also ignores included columns.
CREATE TABLE rates (cost numeric, name text);
INSERT INTO rates VALUES(1.0,NULL);
CREATE UNIQUE INDEX cost_key ON rates(cost) INCLUDE (name);
INSERT INTO rates VALUES(1.00,'two');
INSERT INTO rates VALUES(1.00,'old') ON CONFLICT (cost) DO UPDATE SET name=excluded.name RETURNING *;
SELECT * FROM rates WHERE cost=1;
DROP INDEX cost_key;
DROP TABLE rates;

-- Included columns need no comparison operator and confer no read permission.
CREATE SCHEMA depot;
CREATE TABLE depot.items (id int, note json);
CREATE UNIQUE INDEX ON depot.items (id DESC) INCLUDE (note);
SELECT indexname,indexdef FROM pg_indexes WHERE schemaname='depot';
INSERT INTO depot.items VALUES (2,'[]'),(1,'[]');
CREATE ROLE writer;
GRANT USAGE ON SCHEMA depot TO writer;
GRANT INSERT,SELECT(id) ON depot.items TO writer;
SET ROLE writer;
INSERT INTO depot.items VALUES (1,'{}') ON CONFLICT(id) DO NOTHING;
INSERT INTO depot.items VALUES (3,'{}') ON CONFLICT(id) DO NOTHING;
SELECT note FROM depot.items;
RESET ROLE;
SELECT * FROM depot.items ORDER BY id DESC LIMIT 2;
ALTER TABLE depot.items DROP COLUMN note;
SELECT indexname FROM pg_indexes WHERE schemaname='depot';
INSERT INTO depot.items VALUES (1);
DROP TABLE depot.items;
DROP SCHEMA depot;
DROP ROLE writer;
