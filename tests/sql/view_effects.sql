CREATE TABLE arrivals (id int PRIMARY KEY, stops int[], details jsonb);
CREATE VIEW scheduled AS SELECT stops AS route, id AS code, details AS data FROM arrivals WHERE id>0 WITH CHECK OPTION;
CREATE TABLE observed(id integer, first_stop integer);
CREATE TABLE batches(n bigint);
CREATE FUNCTION record_arrival() RETURNS trigger LANGUAGE plpgsql AS
  $$ BEGIN INSERT INTO observed VALUES (NEW.id, NEW.stops[1]); RETURN NULL; END $$;
CREATE FUNCTION record_batch() RETURNS trigger LANGUAGE plpgsql AS
  $$ BEGIN INSERT INTO batches SELECT count(*) FROM accepted; RETURN NULL; END $$;
CREATE TRIGGER log_one AFTER INSERT ON arrivals FOR EACH ROW EXECUTE FUNCTION record_arrival();
CREATE TRIGGER log_count AFTER INSERT ON arrivals REFERENCING NEW TABLE AS accepted
  FOR EACH STATEMENT EXECUTE FUNCTION record_batch();
INSERT INTO scheduled(code,route[1],route[3],data['ready']) VALUES(1,2,6,'true'),(2,3,5,'false') RETURNING *;
INSERT INTO scheduled(code,route[1]) VALUES(3,7),(-1,8);
SELECT * FROM observed ORDER BY id;
SELECT * FROM batches ORDER BY n;
SELECT * FROM arrivals ORDER BY id;
BEGIN;
UPDATE scheduled SET route[2]=4,data['ready']='true' WHERE code=2 RETURNING *;
ROLLBACK;
SELECT * FROM scheduled ORDER BY code;
DROP VIEW scheduled;
DROP TABLE arrivals;
DROP FUNCTION record_arrival();
DROP FUNCTION record_batch();
DROP TABLE observed,batches;
