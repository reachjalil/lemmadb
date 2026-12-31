CREATE TABLE locations (id integer PRIMARY KEY);
INSERT INTO locations VALUES(1),(2);
CREATE TABLE parcels (k int PRIMARY KEY, loc int REFERENCES locations(id)) PARTITION BY RANGE(k);
CREATE TABLE early_parcels PARTITION OF parcels FOR VALUES FROM(0) TO(10);
CREATE TABLE late_parcels PARTITION OF parcels FOR VALUES FROM(10) TO(20);
INSERT INTO parcels VALUES(1,1),(11,2);
MERGE INTO parcels AS p USING (VALUES(1,13,2),(11,3,1),(6,6,1)) AS s(old_k,new_k,loc) ON p.k=s.old_k
  WHEN MATCHED THEN UPDATE SET k=s.new_k, loc=s.loc
  WHEN NOT MATCHED THEN INSERT VALUES (s.new_k,s.loc);
SELECT * FROM early_parcels ORDER BY k;
SELECT * FROM late_parcels ORDER BY k;
MERGE INTO parcels AS p USING (VALUES(1,1),(13,8)) AS s(k,loc) ON p.k=s.k
  WHEN MATCHED THEN UPDATE SET loc=s.loc
  WHEN NOT MATCHED THEN INSERT VALUES(s.k,s.loc);
SELECT * FROM parcels ORDER BY k;
DROP TABLE parcels, locations;
CREATE TABLE counters (id integer PRIMARY KEY, n integer, label text);
CREATE TABLE increments (id int, d int, label text);
INSERT INTO counters VALUES(1,2,'old');
INSERT INTO increments VALUES(1,3,'hidden'),(2,4,'new');
CREATE ROLE mover;
GRANT USAGE ON SCHEMA public TO PUBLIC;
GRANT SELECT(id,n), INSERT(id,n), UPDATE(n) ON counters TO mover;
GRANT SELECT(id,d) ON increments TO mover;
SET ROLE mover;
MERGE INTO counters c USING increments i ON c.id=i.id
  WHEN MATCHED THEN UPDATE SET n=n+i.d WHEN NOT MATCHED THEN INSERT(id,n) VALUES(i.id,d);
MERGE INTO counters c USING increments i ON c.id=i.id
  WHEN MATCHED THEN UPDATE SET label=i.label;
MERGE INTO counters c USING increments i ON c.id=i.id
  WHEN MATCHED THEN DELETE;
MERGE INTO counters c USING increments i ON c.id=i.id
  WHEN MATCHED THEN UPDATE SET n=0 RETURNING c.label;
RESET ROLE;
SELECT * FROM counters ORDER BY id;
DROP TABLE counters, increments;
DROP ROLE mover;
