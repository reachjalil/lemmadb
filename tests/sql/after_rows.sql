CREATE TABLE orders(id int PRIMARY KEY, qty int, total int GENERATED ALWAYS AS (qty*2) STORED);
CREATE TABLE history(seq serial, marker text, op text, id int, was int, now_qty int, total int);
CREATE FUNCTION record_row() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO history(marker, op, id, was, now_qty, total)
    VALUES(TG_NAME, TG_OP, coalesce(NEW.id, OLD.id), OLD.qty, NEW.qty, NEW.total);
    RETURN NULL;
END $$;
CREATE FUNCTION finish_rows() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO history(marker, op) VALUES(TG_LEVEL, TG_OP);
    RETURN NULL;
END $$;
CREATE FUNCTION adjust_qty() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.qty := NEW.qty + coalesce(OLD.qty,1);
    RETURN NEW;
END $$;
CREATE TRIGGER adjust BEFORE INSERT OR UPDATE ON orders FOR EACH ROW EXECUTE FUNCTION adjust_qty();
CREATE TRIGGER z_row AFTER INSERT OR DELETE OR UPDATE ON orders FOR EACH ROW EXECUTE FUNCTION record_row();
CREATE TRIGGER a_qty AFTER UPDATE OF qty ON orders FOR EACH ROW EXECUTE FUNCTION record_row();
CREATE TRIGGER finish AFTER INSERT OR UPDATE OR DELETE ON orders EXECUTE FUNCTION finish_rows();
SELECT tgname, tgtype, pg_get_triggerdef(oid) FROM pg_trigger WHERE tgrelid='orders'::regclass ORDER BY tgname;
INSERT INTO orders VALUES(1,2),(2,4) RETURNING *;
INSERT INTO orders VALUES(2,8),(3,10) ON CONFLICT(id) DO UPDATE SET qty=excluded.qty RETURNING *;
INSERT INTO orders VALUES(3,5) ON CONFLICT DO NOTHING;
UPDATE orders SET id=4 WHERE id=3;
UPDATE orders SET qty=1 WHERE id=1;
DELETE FROM orders WHERE id=4;
DELETE FROM orders WHERE false;
SELECT marker,op,id,was,now_qty,total FROM history ORDER BY seq;
TRUNCATE history;
BEGIN;
DELETE FROM orders;
ROLLBACK;
COPY orders(id,qty) FROM STDIN;
5	4
6	5
\.
SELECT marker,op,id,was,now_qty,total FROM history ORDER BY seq;
CREATE FUNCTION reject_row() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'reject % % -> %', TG_OP, OLD.qty, NEW.qty;
END $$;
CREATE TRIGGER zz_stop AFTER DELETE ON orders FOR EACH ROW EXECUTE FUNCTION reject_row();
DELETE FROM orders WHERE id=5;
SELECT * FROM orders ORDER BY id;
SELECT count(*) FROM history;
DROP TABLE orders;
DROP TABLE history;
DROP FUNCTION record_row();
DROP FUNCTION finish_rows();
DROP FUNCTION adjust_qty();
DROP FUNCTION reject_row();
CREATE TABLE source_rows(id int PRIMARY KEY, label text);
CREATE TABLE child_rows(id int REFERENCES source_rows ON DELETE CASCADE, label text);
CREATE TABLE log_rows(op text, id int, label text);
CREATE FUNCTION remember_row() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO log_rows VALUES(TG_OP, coalesce(NEW.id,OLD.id), upper(coalesce(NEW.label,OLD.label)));
    RETURN OLD;
END $$;
CREATE TRIGGER remember AFTER INSERT OR DELETE ON child_rows FOR EACH ROW EXECUTE FUNCTION remember_row();
INSERT INTO source_rows VALUES(1,'a');
INSERT INTO child_rows VALUES(1,'it''s here');
DELETE FROM source_rows;
SELECT * FROM log_rows ORDER BY op;
CREATE OR REPLACE FUNCTION remember_row() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO log_rows VALUES(TG_OP, NEW.missing, NULL);
    RETURN NEW;
END $$;
INSERT INTO source_rows VALUES(2,'b');
INSERT INTO child_rows VALUES(2,'x');
SELECT count(*) FROM child_rows;
DROP TABLE child_rows;
DROP TABLE log_rows;
DROP TABLE source_rows;
DROP FUNCTION remember_row();
