CREATE TABLE assets (id int PRIMARY KEY, qty int NOT NULL CHECK (qty >= 0), note text DEFAULT 'new');
CREATE TABLE shipment (id int, n int);
INSERT INTO assets VALUES(1,10,'keep'), (2,4,'old'), (3,8,'gone'), (4,1,'left');
INSERT INTO shipment VALUES(1,0), (2,3), (3,-1), (5,8), (6,0);
MERGE INTO assets AS a USING shipment s ON s.id = a.id
  WHEN MATCHED AND n=0 THEN DO NOTHING
  WHEN MATCHED AND n<0 THEN DELETE
  WHEN MATCHED THEN UPDATE SET qty=qty+s.n, note=DEFAULT
  WHEN NOT MATCHED BY TARGET AND s.n>0 THEN INSERT (id,qty) VALUES (s.id,s.n)
  WHEN NOT MATCHED BY SOURCE THEN UPDATE SET note='stale';
SELECT * FROM assets ORDER BY id;
MERGE INTO assets a USING (VALUES (2,5), (3,4)) AS s(id,n) ON a.id=s.id
  WHEN MATCHED THEN UPDATE SET qty=s.n
  WHEN NOT MATCHED THEN INSERT VALUES (s.id,s.n,DEFAULT);
SELECT * FROM assets ORDER BY id;
MERGE INTO assets a USING (SELECT id,n FROM shipment WHERE id=2) s ON a.id=s.id
  WHEN MATCHED THEN UPDATE SET qty=qty+n RETURNING *;
MERGE INTO assets a USING (VALUES (6,3)) AS s(id,n) ON a.id=s.id
  WHEN NOT MATCHED THEN INSERT (id, qty) VALUES (s.id, s.n) RETURNING a.*,s.n,merge_action();
MERGE INTO assets a USING (SELECT 6 AS k) s ON a.id=s.k
  WHEN MATCHED THEN DELETE RETURNING a.id, a.qty, s.k, merge_action();
BEGIN;
MERGE INTO assets a USING shipment s ON a.id=s.id
  WHEN MATCHED THEN UPDATE SET qty=n;
ROLLBACK;
SELECT * FROM assets ORDER BY id;
MERGE INTO assets a USING (VALUES(1),(1)) s(k) ON a.id=s.k
  WHEN MATCHED THEN UPDATE SET qty=50;
SELECT * FROM assets WHERE id=1;
MERGE INTO assets a USING (VALUES(1),(1)) s(k) ON a.id=s.k
  WHEN MATCHED THEN DELETE;
SELECT * FROM assets WHERE id=1;
MERGE INTO assets a USING shipment s ON a.id=s.id
  WHEN MATCHED THEN DO NOTHING WHEN MATCHED THEN DELETE;
MERGE INTO assets a USING shipment s ON a.id=s.id
  WHEN NOT MATCHED THEN DO NOTHING WHEN NOT MATCHED THEN INSERT DEFAULT VALUES;
MERGE INTO assets a USING shipment s ON a.id=s.id
  WHEN NOT MATCHED BY SOURCE THEN DO NOTHING WHEN NOT MATCHED BY SOURCE THEN DELETE;
DROP TABLE assets, shipment;
