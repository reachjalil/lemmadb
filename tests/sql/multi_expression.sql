CREATE TABLE stock (shop int, label text, code text, qty int, live bool);
INSERT INTO stock VALUES (1,'Tea','XL',1,true), (2,'tea','xl',2,true),
  (1,'TEA','s',3,true), (1,'teA','xl',4,false), (1,NULL,'s',5,true), (1,NULL,'s',6,true);
CREATE UNIQUE INDEX all_stock ON stock (shop,lower(label),upper(code));
CREATE UNIQUE INDEX live_stock ON stock (shop,lower(label),upper(code)) WHERE live;
CREATE INDEX ON stock (upper(code),shop);
SELECT indexname,indexdef FROM pg_indexes WHERE tablename='stock' ORDER BY indexname;
SELECT indkey,indclass,indoption,indisunique,pg_get_expr(indexprs,indrelid),pg_get_expr(indpred,indrelid)
  FROM pg_index WHERE indrelid='stock'::regclass ORDER BY indisunique;
SELECT pg_get_indexdef('live_stock'::regclass,1,true),pg_get_indexdef('live_stock'::regclass,2,true),
       pg_get_indexdef('live_stock'::regclass,3,true),pg_get_indexdef('live_stock'::regclass,4,true);
SELECT attnum,attname FROM pg_attribute WHERE attrelid='live_stock'::regclass AND attnum>0 ORDER BY attnum;
SELECT * FROM stock WHERE shop=1 AND lower(label)='tea' AND upper(code)='XL' AND live;
SELECT * FROM stock WHERE shop=1 AND lower(label)='tea' AND upper(code)='XL' ORDER BY qty;
SELECT * FROM stock WHERE shop=1 AND lower(label)='tea' AND live ORDER BY qty;
SELECT * FROM stock WHERE 'XL'=upper(code) AND shop=1 ORDER BY qty;
INSERT INTO stock VALUES (1,'TEA','xL',7,true);
INSERT INTO stock VALUES (1,'TEA','xL',7,true) ON CONFLICT (shop,label,code) WHERE live DO NOTHING;
INSERT INTO stock VALUES (1,'TEA','xL',7,true) ON CONFLICT (shop,lower(code),upper(label)) WHERE live DO NOTHING;
INSERT INTO stock VALUES (1,'TEA','xL',7,true) ON CONFLICT (shop,lower(label),upper(code)) DO NOTHING;
INSERT INTO stock VALUES (1,'TEA','xL',7,true) ON CONFLICT (upper(code),shop,(lower(label))) WHERE live
  DO UPDATE SET qty=stock.qty+excluded.qty RETURNING *;
INSERT INTO stock VALUES (1,'TEA','xL',9,false) ON CONFLICT (shop,lower(label),upper(code)) WHERE live DO NOTHING RETURNING *;
INSERT INTO stock VALUES (1,NULL,'s',10,true) ON CONFLICT (shop,lower(label),upper(code)) WHERE live DO NOTHING RETURNING *;
UPDATE stock SET shop=1 WHERE shop=2;
UPDATE stock SET live=true WHERE qty=4;
BEGIN;
UPDATE stock SET live=false WHERE qty=8;
UPDATE stock SET live=true WHERE qty=4;
SELECT * FROM stock WHERE lower(label)='tea' AND shop=1 AND 'XL'=upper(code) AND live;
ROLLBACK;
ALTER TABLE stock RENAME COLUMN code TO "Item";
ALTER TABLE stock RENAME COLUMN shop TO branch;
REINDEX INDEX live_stock;
SELECT pg_get_indexdef('live_stock'::regclass);
INSERT INTO stock VALUES (1,'TEA','xL',7,true);
ALTER TABLE stock DROP COLUMN live;
SELECT indexname,indexdef FROM pg_indexes WHERE tablename='stock' ORDER BY indexname;
DROP TABLE stock;

-- One source column can occupy several key positions, with and without a function.
CREATE TABLE words (word text, other text, n int);
CREATE UNIQUE INDEX ON words (lower(word),lower(other),word);
SELECT indexname,indexdef FROM pg_indexes WHERE tablename='words';
SELECT attnum,attname FROM pg_attribute WHERE attrelid='words_lower_lower1_word_idx'::regclass AND attnum>0 ORDER BY attnum;
SELECT pg_get_indexdef('words_lower_lower1_word_idx'::regclass,1,true),
       pg_get_indexdef('words_lower_lower1_word_idx'::regclass,3,true);
INSERT INTO words VALUES ('Ab','CD',1),('ab','cd',2);
INSERT INTO words VALUES ('ab','Cd',3);
INSERT INTO words VALUES ('ab','Cd',3) ON CONFLICT (word,lower(other),lower(word)) DO UPDATE SET n=excluded.n RETURNING *;
INSERT INTO words VALUES ('ab','Cd',3) ON CONFLICT (other,lower(word),lower(other)) DO NOTHING;
SELECT n FROM words WHERE word='Ab' AND lower(word)='ab' AND lower(other)='cd';
DROP TABLE words;

CREATE TABLE accounts (org numeric, name text, note text);
CREATE UNIQUE INDEX local_name ON accounts (lower(name),org) NULLS NOT DISTINCT;
INSERT INTO accounts VALUES (1.0,'A','one'),(NULL,'A','two'),(1.00,NULL,'three'),(NULL,NULL,'four');
INSERT INTO accounts VALUES (1.00,'a','same');
INSERT INTO accounts VALUES (NULL,'a','same');
INSERT INTO accounts VALUES (1.000,NULL,'updated') ON CONFLICT (org,lower(name)) DO UPDATE SET note=excluded.note RETURNING *;
INSERT INTO accounts VALUES (NULL,NULL,'same') ON CONFLICT DO NOTHING RETURNING *;
SELECT * FROM accounts WHERE org=1 AND lower(name)='a';
SELECT * FROM accounts ORDER BY org,name;
DROP TABLE accounts;

-- A filtered and a full index can enforce the same pair in different orders.
CREATE TABLE pairs (bucket int, k text, live bool);
CREATE UNIQUE INDEX live_pair ON pairs(lower(k),bucket) WHERE live;
CREATE UNIQUE INDEX every_pair ON pairs(bucket,lower(k));
INSERT INTO pairs VALUES (1,'A',false);
INSERT INTO pairs VALUES (1,'a',false) ON CONFLICT (lower(k),bucket) WHERE live DO NOTHING RETURNING *;
INSERT INTO pairs VALUES (1,'a',true) ON CONFLICT (lower(k),bucket) WHERE live DO UPDATE SET live=true RETURNING *;
SELECT * FROM pairs;
DROP TABLE pairs;

-- Included values are payload, even when their source also appears in a function.
CREATE TABLE tags (id int, label text, owner_id int, live bool);
CREATE UNIQUE INDEX ON tags (owner_id, lower(label)) INCLUDE (id,label) WHERE live;
SELECT indexname,indexdef FROM pg_indexes WHERE tablename='tags';
SELECT indkey,indnkeyatts,indnatts,pg_get_expr(indexprs,indrelid) FROM pg_index WHERE indrelid='tags'::regclass;
INSERT INTO tags VALUES (1,'Tag',5,true),(2,'TAG',5,false);
INSERT INTO tags VALUES (NULL,'tag',5,true);
INSERT INTO tags VALUES (NULL,'tag',5,true) ON CONFLICT (lower(label),owner_id) WHERE live
  DO UPDATE SET id=excluded.id RETURNING *;
INSERT INTO tags VALUES (4,'tag',5,true) ON CONFLICT (lower(label),owner_id,id) WHERE live DO NOTHING;
DROP TABLE tags;

-- A single expression plus included columns keeps the original text comparison.
CREATE TABLE items (id int, name text, payload json);
CREATE UNIQUE INDEX included_name ON items (lower(name)) INCLUDE (id,payload);
INSERT INTO items VALUES (1,'Tea','[]');
INSERT INTO items VALUES (2,'tea','{}') ON CONFLICT (lower(name)) DO UPDATE SET payload=excluded.payload RETURNING *;
SELECT pg_get_indexdef('included_name'::regclass,2,true),pg_get_indexdef('included_name'::regclass);
CREATE INDEX overlap ON items (id,lower(name)) INCLUDE (id);
CREATE INDEX repeated ON items (id,lower(name)) INCLUDE (payload,payload);
CREATE INDEX wrong ON items (name,upper(id));
CREATE INDEX extra ON items (id DESC, lower(name) DESC);
SELECT pg_get_indexdef('extra'::regclass),indoption FROM pg_index WHERE indexrelid='extra'::regclass;
SELECT * FROM items WHERE id=1 AND lower(name)='tea';
ALTER TABLE items ALTER COLUMN id TYPE bigint;
SELECT id,pg_typeof(id) FROM items WHERE id=1 AND lower(name)='tea';
ALTER TABLE items ADD CONSTRAINT check_name UNIQUE USING INDEX included_name;
DROP TABLE items;
