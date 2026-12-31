CREATE TABLE stock (id int PRIMARY KEY, qty int);
CREATE TABLE log_changes (step serial, timing text, label text);
CREATE FUNCTION log_dml() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO log_changes(timing,label) VALUES (TG_WHEN, TG_OP);
  RETURN NULL;
END $$;
INSERT INTO stock VALUES (1,2),(3,7);
CREATE TRIGGER starting BEFORE INSERT OR DELETE OR UPDATE ON stock EXECUTE FUNCTION log_dml();
CREATE TRIGGER ending AFTER INSERT OR DELETE OR UPDATE ON stock EXECUTE FUNCTION log_dml();
MERGE INTO stock AS t USING (VALUES(1,3),(2,7)) AS s(i,n) ON t.id=s.i
  WHEN MATCHED THEN UPDATE SET qty=qty+n
  WHEN NOT MATCHED BY SOURCE THEN DELETE
  WHEN NOT MATCHED THEN INSERT VALUES (s.i,s.n);
SELECT timing,label FROM log_changes ORDER BY step;
SELECT * FROM stock ORDER BY id;
TRUNCATE log_changes;
WITH feed AS (SELECT 1 AS id, 4 AS qty)
MERGE INTO stock AS t USING feed ON t.id=feed.id
  WHEN MATCHED THEN DO NOTHING
  WHEN NOT MATCHED THEN INSERT VALUES (feed.id,feed.qty);
SELECT timing,label FROM log_changes ORDER BY step;
BEGIN;
SAVEPOINT before_change;
MERGE INTO stock a USING stock b ON a.id=b.id
  WHEN MATCHED THEN UPDATE SET qty=a.qty+b.qty;
SELECT * FROM stock ORDER BY id;
ROLLBACK TO before_change;
COMMIT;
SELECT * FROM stock ORDER BY id;
PREPARE stock_change(int,int) AS
MERGE INTO stock t USING (SELECT $1 AS k,$2 AS n) s ON t.id=s.k
  WHEN MATCHED THEN UPDATE SET qty=s.n
  WHEN NOT MATCHED THEN INSERT VALUES (s.k,s.n) RETURNING merge_action() AS changed, t.id,t.qty;
EXECUTE stock_change(2,10);
EXECUTE stock_change(3,11);
DEALLOCATE stock_change;
WITH done AS (
  MERGE INTO stock AS t USING (SELECT 2 AS k) AS s ON t.id=s.k
    WHEN NOT MATCHED BY SOURCE THEN DELETE RETURNING merge_action() AS op, t.id, s.k
) SELECT * FROM done ORDER BY id;
SELECT * FROM stock ORDER BY id;
DROP TABLE stock;
DROP FUNCTION log_dml();
DROP TABLE log_changes;
CREATE TEMP TABLE changes(id int PRIMARY KEY, n int DEFAULT 42);
MERGE INTO changes AS t USING (SELECT 7 AS id) AS s ON t.id=s.id
  WHEN NOT MATCHED THEN INSERT (id) VALUES (s.id) RETURNING t.*;
MERGE INTO changes AS t USING (SELECT 7 AS id) AS s ON t.id=s.id
  WHEN MATCHED THEN UPDATE SET n=n+1 RETURNING t.*;
DROP TABLE changes;
