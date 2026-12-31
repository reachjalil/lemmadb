CREATE TABLE entries(day int, id int, label text, active bool) PARTITION BY RANGE(day);
CREATE TABLE early PARTITION OF entries FOR VALUES FROM (0) TO (10);
INSERT INTO entries VALUES(2,1,'Tea',true),(2,2,'tea',false),(3,3,'Tea',true);
CREATE UNIQUE INDEX missing_day ON entries (lower(label));
CREATE UNIQUE INDEX included_day ON entries (upper(label)) INCLUDE(day);
CREATE UNIQUE INDEX day_label ON entries(lower(label),day) INCLUDE(id) WHERE active;
CREATE INDEX labels ON entries(upper(label));
CREATE TABLE late PARTITION OF entries FOR VALUES FROM (10) TO (20);
SELECT indexname,indexdef FROM pg_indexes WHERE tablename IN ('entries','early','late') ORDER BY indexname;
SELECT inhrelid::regclass,inhparent::regclass FROM pg_inherits
  WHERE inhparent IN ('day_label'::regclass,'labels'::regclass) ORDER BY inhrelid::regclass::text;
INSERT INTO entries VALUES (2,4,'TEA',true);
INSERT INTO early VALUES (2,4,'TEA',true);
INSERT INTO entries VALUES (2,4,'TEA',true) ON CONFLICT (day,lower(label)) WHERE active
  DO UPDATE SET id=excluded.id RETURNING *;
INSERT INTO entries VALUES (12,5,'TEA',true),(13,6,'TEA',true);
UPDATE entries SET day=12 WHERE id=4;
UPDATE entries SET day=14 WHERE id=4 RETURNING *;
SELECT * FROM entries WHERE upper(label)='TEA' ORDER BY id;
SELECT id FROM entries WHERE day=14 AND lower(label)='tea' AND active;
BEGIN;
DROP INDEX day_label;
INSERT INTO late VALUES(14,10,'TEA',true);
ROLLBACK;
INSERT INTO late VALUES(14,10,'TEA',true);
DROP INDEX early_upper_idx;

CREATE TABLE extra(day int, id int, label text, active bool);
CREATE UNIQUE INDEX local_key ON extra(lower(label),day) INCLUDE(id) WHERE active;
CREATE INDEX other_key ON extra(lower(label));
INSERT INTO extra VALUES (22,7,'Tea',true);
ALTER TABLE entries ATTACH PARTITION extra FOR VALUES FROM (20) TO (30);
SELECT indexname FROM pg_indexes WHERE tablename='extra' ORDER BY indexname;
BEGIN;
REINDEX INDEX day_label;
ROLLBACK;
REINDEX INDEX day_label;
SELECT inhparent::regclass FROM pg_inherits WHERE inhrelid='local_key'::regclass;
INSERT INTO entries VALUES (22,8,'tea',true) ON CONFLICT (day,lower(label)) WHERE active
  DO UPDATE SET id=excluded.id RETURNING *;
INSERT INTO extra VALUES(22,9,'TEA',true);
DROP INDEX labels;
DROP INDEX day_label;
SELECT indexname FROM pg_indexes WHERE tablename IN ('early','late','extra','entries') ORDER BY indexname;
DROP TABLE entries;

-- Duplicates in one partition must undo the whole index build.
CREATE TABLE stock(day int, label text) PARTITION BY RANGE(day);
CREATE TABLE first_stock PARTITION OF stock FOR VALUES FROM (0) TO (10);
CREATE TABLE last_stock PARTITION OF stock FOR VALUES FROM (10) TO (20);
INSERT INTO stock VALUES (1,'Tag'),(11,'TAG'),(11,'tag');
CREATE UNIQUE INDEX per_day ON stock(day,upper(label));
SELECT indexname FROM pg_indexes WHERE tablename IN ('stock','first_stock','last_stock') ORDER BY indexname;
INSERT INTO stock VALUES (1,'tag');
SELECT * FROM stock ORDER BY day,label;
DROP TABLE stock;

-- Attachment checks a child's existing rows before linking its index.
CREATE TABLE pending(day int, label text) PARTITION BY RANGE(day);
CREATE UNIQUE INDEX per_day ON pending(day,lower(label)) NULLS NOT DISTINCT;
CREATE TABLE incoming(day int, label text);
INSERT INTO incoming VALUES (12,NULL),(12,NULL);
ALTER TABLE pending ATTACH PARTITION incoming FOR VALUES FROM (10) TO (20);
SELECT count(*) FROM pending;
SELECT count(*) FROM incoming;
SELECT indexname FROM pg_indexes WHERE tablename='incoming';
DELETE FROM incoming;
INSERT INTO incoming VALUES (12,NULL);
ALTER TABLE pending ATTACH PARTITION incoming FOR VALUES FROM (10) TO (20);
INSERT INTO pending VALUES (12,NULL) ON CONFLICT (lower(label),day) DO UPDATE SET label='New' RETURNING *;
INSERT INTO pending VALUES (12,'NEW');
DROP TABLE pending;

CREATE TABLE tags(day int, id int, tag text) PARTITION BY RANGE(day);
CREATE UNIQUE INDEX day_tag ON tags(day,lower(tag));
CREATE TABLE low_tags PARTITION OF tags FOR VALUES FROM (0) TO (10);
CREATE TABLE high_tags PARTITION OF tags FOR VALUES FROM (10) TO (20);
INSERT INTO tags VALUES (1,1,NULL),(10,2,NULL);
UPDATE tags SET day=10 WHERE id=1;
INSERT INTO tags VALUES (10,3,NULL) ON CONFLICT (day,lower(tag)) DO NOTHING;
SELECT * FROM high_tags ORDER BY id;
DROP TABLE tags;
