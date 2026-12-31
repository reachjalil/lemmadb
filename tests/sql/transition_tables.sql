CREATE TABLE products(id int PRIMARY KEY, qty int, total int GENERATED ALWAYS AS (qty*2) STORED);
CREATE TABLE audit(seq serial, op text, id int, previous int, current_qty int);
CREATE TABLE summary(seq serial, op text, affected bigint, total bigint);
CREATE FUNCTION added() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO audit(op,id,current_qty) SELECT TG_OP,id,qty FROM fresh ORDER BY id;
    RETURN NULL;
END $$;
CREATE FUNCTION revised() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO audit(op,id,previous,current_qty)
    SELECT TG_OP,a.id,a.qty,b.qty FROM prior a JOIN fresh b ON a.id=b.id ORDER BY a.id;
    RETURN NULL;
END $$;
CREATE FUNCTION removed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO audit(op,id,previous) SELECT TG_OP,id,qty FROM prior ORDER BY id;
    RETURN NULL;
END $$;
CREATE FUNCTION summarize() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO summary(op,affected,total) SELECT TG_OP,count(*),sum(total) FROM fresh;
    RETURN NULL;
END $$;
CREATE TRIGGER bad BEFORE INSERT ON products REFERENCING NEW TABLE AS fresh EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER TRUNCATE ON products REFERENCING NEW TABLE AS fresh EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER INSERT OR UPDATE ON products REFERENCING NEW TABLE AS fresh EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER UPDATE OF qty ON products REFERENCING NEW TABLE AS fresh EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER INSERT ON products REFERENCING OLD TABLE AS prior EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER DELETE ON products REFERENCING NEW TABLE AS fresh EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER UPDATE ON products REFERENCING OLD TABLE AS changes NEW TABLE AS changes EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER UPDATE ON products REFERENCING NEW TABLE AS fresh NEW TABLE AS changes EXECUTE FUNCTION added();
CREATE TRIGGER bad AFTER UPDATE ON products REFERENCING OLD TABLE AS prior OLD TABLE AS changes EXECUTE FUNCTION added();
CREATE TRIGGER log_insert AFTER INSERT ON products REFERENCING NEW TABLE fresh EXECUTE FUNCTION added();
CREATE TRIGGER log_update AFTER UPDATE ON products REFERENCING NEW TABLE AS fresh OLD TABLE AS prior EXECUTE FUNCTION revised();
CREATE TRIGGER log_delete AFTER DELETE ON products REFERENCING OLD TABLE prior EXECUTE FUNCTION removed();
CREATE TRIGGER sum_insert AFTER INSERT ON products REFERENCING NEW TABLE AS fresh EXECUTE FUNCTION summarize();
CREATE TRIGGER sum_update AFTER UPDATE ON products REFERENCING NEW TABLE AS fresh EXECUTE FUNCTION summarize();
SELECT tgname, tgoldtable, tgnewtable, pg_get_triggerdef(oid) FROM pg_trigger WHERE tgrelid='products'::regclass ORDER BY tgname;
SELECT trigger_name, action_reference_old_table, action_reference_new_table FROM information_schema.triggers
WHERE event_object_table='products' ORDER BY trigger_name;
INSERT INTO products VALUES(1,2),(2,4);
UPDATE products SET qty=qty+1;
INSERT INTO products VALUES(1,7),(3,9) ON CONFLICT(id) DO UPDATE SET qty=excluded.qty;
INSERT INTO products VALUES(3,5) ON CONFLICT DO NOTHING;
UPDATE products SET qty=2 WHERE false;
DELETE FROM products WHERE id<>1;
BEGIN;
INSERT INTO products VALUES(9,3);
ROLLBACK;
COPY products(id,qty) FROM STDIN;
4	8
5	10
\.
SELECT op,id,previous,current_qty FROM audit ORDER BY seq;
SELECT op,affected,total FROM summary ORDER BY seq;
SELECT * FROM products ORDER BY id;
TRUNCATE summary;
CREATE TRIGGER row_summary AFTER INSERT ON products REFERENCING NEW TABLE AS fresh FOR EACH ROW EXECUTE FUNCTION summarize();
INSERT INTO products VALUES(6,1),(7,2);
SELECT op,affected,total FROM summary ORDER BY seq;
DROP TRIGGER row_summary ON products;
CREATE TABLE fresh(id int, qty int);
INSERT INTO fresh VALUES(9,99);
TRUNCATE audit;
INSERT INTO products VALUES(8,16);
SELECT op,id,previous,current_qty FROM audit ORDER BY seq;
SELECT * FROM fresh;
DROP TABLE fresh;
DROP TABLE products;
DROP TABLE audit;
DROP TABLE summary;
DROP FUNCTION added();
DROP FUNCTION revised();
DROP FUNCTION removed();
DROP FUNCTION summarize();
