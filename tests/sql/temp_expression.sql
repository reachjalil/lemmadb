CREATE TABLE catalog_items (id int, label text);
CREATE INDEX folded ON catalog_items (lower(label));
INSERT INTO catalog_items VALUES (10,'permanent');

CREATE TEMP TABLE catalog_items (id int, category numeric, label text, code text, live bool);
INSERT INTO catalog_items VALUES (1,1.0,'Tea','s',true),(2,1,'tea','S',false),(3,2,'Tea','S',true);
CREATE UNIQUE INDEX folded ON pg_temp.catalog_items (category, lower(label), upper(code)) INCLUDE (id) WHERE live;
CREATE INDEX ON catalog_items (upper(code));
CREATE INDEX bad_key ON catalog_items (lower(id));
SELECT relpersistence,pg_table_is_visible(oid),oid='folded'::regclass AS chosen,
       oid='pg_temp.folded'::regclass AS local FROM pg_class WHERE relname='folded' ORDER BY relpersistence;
SELECT pg_get_indexdef('folded'::regclass,0,true);
SELECT indexname FROM pg_indexes WHERE tablename='catalog_items' AND schemaname LIKE 'pg_temp%' ORDER BY indexname;
SELECT indkey,indisunique,indnkeyatts,indnatts,pg_get_expr(indexprs,indrelid),pg_get_expr(indpred,indrelid)
  FROM pg_index WHERE indrelid='pg_temp.catalog_items'::regclass ORDER BY indisunique;
SELECT attnum,attname FROM pg_attribute WHERE attrelid='folded'::regclass AND attnum>0 ORDER BY attnum;
INSERT INTO catalog_items VALUES (4,1.00,'TEA','S',true) ON CONFLICT (upper(code),category,lower(label)) WHERE live
  DO UPDATE SET id=excluded.id RETURNING *;
INSERT INTO catalog_items VALUES (5,1.00,'tea','S',true) ON CONFLICT (category,lower(label),upper(code)) DO NOTHING;
INSERT INTO catalog_items VALUES (6,1,'TEA','S',false),(7,1,NULL,'S',true),(8,1,NULL,'S',true) ON CONFLICT DO NOTHING;
SELECT * FROM catalog_items ORDER BY id;
BEGIN;
SAVEPOINT keep_index;
DROP INDEX pg_temp.folded;
SELECT pg_table_is_visible('public.folded'::regclass);
UPDATE catalog_items SET live=true WHERE id=2 RETURNING *;
ROLLBACK TO keep_index;
INSERT INTO catalog_items VALUES (9,1,'TEA','s',true) ON CONFLICT DO NOTHING RETURNING *;
COMMIT;
SELECT * FROM public.catalog_items;
DISCARD TEMP;
SELECT * FROM catalog_items;
SELECT pg_table_is_visible('folded'::regclass);
DROP TABLE catalog_items;

BEGIN;
CREATE TEMP TABLE pending (name text, n int) ON COMMIT DELETE ROWS;
CREATE UNIQUE INDEX label_key ON pending (lower(name)) NULLS NOT DISTINCT;
INSERT INTO pending VALUES ('note',1),('NOTE',2),(NULL,3),(NULL,4) ON CONFLICT DO NOTHING;
SELECT * FROM pending ORDER BY n;
CREATE TEMP TABLE transient (val text) ON COMMIT DROP;
CREATE INDEX transient_key ON transient (upper(val));
COMMIT;
SELECT count(*) FROM pending;
SELECT relname FROM pg_class WHERE relname IN ('label_key','transient_key') ORDER BY relname;
BEGIN;
INSERT INTO pending VALUES ('NOTE',5),(NULL,6);
INSERT INTO pending VALUES ('note',7),(NULL,8) ON CONFLICT (lower(name))
  DO UPDATE SET n=excluded.n RETURNING *;
SELECT * FROM pending ORDER BY n;
ROLLBACK;
DROP TABLE pending;

BEGIN;
CREATE ROLE temp_reader;
CREATE TEMP TABLE draft (title text);
CREATE UNIQUE INDEX draft_key ON draft(lower(title));
SET ROLE temp_reader;
SAVEPOINT before_change;
CREATE INDEX another ON draft(upper(title));
ROLLBACK TO before_change;
DROP INDEX pg_temp.draft_key;
ROLLBACK TO before_change;
RESET ROLE;
SELECT pg_get_indexdef('draft_key'::regclass,1,true);
ROLLBACK;
