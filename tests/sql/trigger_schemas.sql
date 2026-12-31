-- A trigger stays bound to the same function across a schema rename.
CREATE SCHEMA dispatch;
CREATE TABLE deliveries(id int PRIMARY KEY, parcels int);
CREATE TABLE totals(event text, n bigint);
CREATE FUNCTION dispatch.record_total() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO totals SELECT TG_OP, sum(parcels) FROM changed;
  RETURN NULL;
END $$;
CREATE TRIGGER arrivals AFTER INSERT ON deliveries
  REFERENCING NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION dispatch.record_total();
INSERT INTO deliveries VALUES (1,3),(2,4);
ALTER SCHEMA dispatch RENAME TO shipping;
DROP FUNCTION shipping.record_total();
INSERT INTO deliveries VALUES (3,1);
SELECT * FROM totals ORDER BY n;
BEGIN;
ALTER SCHEMA shipping RENAME TO incoming;
INSERT INTO deliveries VALUES (4,8);
ROLLBACK;
INSERT INTO deliveries VALUES (4,2);
SELECT * FROM totals ORDER BY n;
DROP TRIGGER arrivals ON deliveries;
DROP FUNCTION shipping.record_total();
DROP SCHEMA shipping;
DROP TABLE deliveries,totals;
