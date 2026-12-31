CREATE TABLE ledger(id int PRIMARY KEY, n int);
CREATE TABLE audit(seq serial, timing text, operation text, level_name text, marker text, origin text);
CREATE FUNCTION mark_events() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO audit(timing, operation, level_name, marker, origin)
    VALUES (TG_WHEN, TG_OP, TG_LEVEL, TG_NAME, TG_TABLE_SCHEMA || '.' || TG_TABLE_NAME);
    RETURN NULL;
END $$;
CREATE TRIGGER bad BEFORE TRUNCATE ON ledger FOR EACH ROW EXECUTE FUNCTION mark_events();
CREATE TRIGGER bad AFTER INSERT OR INSERT ON ledger EXECUTE FUNCTION mark_events();
CREATE TRIGGER z_first BEFORE INSERT OR UPDATE OR DELETE OR TRUNCATE ON ledger FOR EACH STATEMENT EXECUTE FUNCTION mark_events();
CREATE TRIGGER a_first BEFORE INSERT ON ledger EXECUTE FUNCTION mark_events();
CREATE TRIGGER last_event AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON ledger FOR STATEMENT EXECUTE FUNCTION mark_events();
CREATE FUNCTION bump() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.n := NEW.n+1; RETURN NEW; END $$;
CREATE TRIGGER bump_row BEFORE INSERT ON ledger FOR EACH ROW EXECUTE FUNCTION bump();
SELECT tgname, tgtype, tgenabled FROM pg_trigger WHERE tgrelid = 'ledger'::regclass ORDER BY tgname;
SELECT pg_get_triggerdef(oid), pg_get_triggerdef(oid, true) FROM pg_trigger
WHERE tgrelid='ledger'::regclass ORDER BY tgname;
SELECT trigger_name, event_manipulation, action_order, action_statement, action_orientation, action_timing
FROM information_schema.triggers WHERE event_object_table = 'ledger' ORDER BY trigger_name, event_manipulation;
INSERT INTO ledger VALUES (1,0),(2,4) RETURNING *;
UPDATE ledger SET n=n+1 WHERE id=7;
DELETE FROM ledger WHERE false;
INSERT INTO ledger SELECT 3,1 WHERE false;
SELECT timing, operation, level_name, marker, origin FROM audit ORDER BY seq;
TRUNCATE audit;
INSERT INTO ledger VALUES (1,10),(3,20) ON CONFLICT(id) DO UPDATE SET n=excluded.n RETURNING *;
INSERT INTO ledger VALUES (4,30) ON CONFLICT(id) DO UPDATE SET n=excluded.n;
INSERT INTO ledger VALUES (1,40) ON CONFLICT DO NOTHING;
SELECT timing, operation, marker FROM audit ORDER BY seq;
TRUNCATE audit;
BEGIN;
ALTER TABLE ledger DISABLE TRIGGER last_event;
UPDATE ledger SET n=9;
SELECT timing, operation, marker FROM audit ORDER BY seq;
ROLLBACK;
CREATE FUNCTION reject_change() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'change rejected'; RETURN NULL; END $$;
CREATE TRIGGER reject_delete AFTER DELETE ON ledger EXECUTE PROCEDURE reject_change();
DELETE FROM ledger WHERE id=1;
SELECT * FROM ledger ORDER BY id;
SELECT count(*) FROM audit;
DROP TRIGGER reject_delete ON ledger;
DROP FUNCTION reject_change();
TRUNCATE ledger;
SELECT timing, operation, marker FROM audit ORDER BY seq;
TRUNCATE audit;
COPY ledger FROM STDIN;
1	8
2	9
\.
SELECT count(*) FROM audit;
COPY ledger FROM STDIN;
\.
SELECT * FROM ledger ORDER BY id;
SELECT timing, operation, marker FROM audit ORDER BY seq;
CREATE FUNCTION announce() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE NOTICE 'statement finished'; RETURN NULL; END $$;
CREATE TRIGGER finished AFTER UPDATE ON ledger EXECUTE FUNCTION announce();
UPDATE ledger SET n=n WHERE false;
CREATE OR REPLACE FUNCTION announce() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE NOTICE '% % % on %.% (%%)', TG_WHEN, TG_OP, TG_LEVEL, TG_TABLE_SCHEMA, TG_TABLE_NAME;
    RETURN NEW;
END $$;
UPDATE ledger SET n=n WHERE false;
CREATE TABLE other_ledger(id int);
CREATE TRIGGER early BEFORE TRUNCATE ON other_ledger EXECUTE FUNCTION mark_events();
CREATE TRIGGER late AFTER TRUNCATE ON other_ledger EXECUTE FUNCTION mark_events();
TRUNCATE audit;
TRUNCATE ledger, other_ledger;
SELECT timing, operation, marker, origin FROM audit ORDER BY seq;
TRUNCATE audit;
INSERT INTO ledger SELECT seq, 1 FROM audit;
SELECT count(*) FROM ledger;
INSERT INTO ledger VALUES (5,3);
TRUNCATE audit;
UPDATE ledger SET n=n+1 FROM audit;
SELECT n FROM ledger ORDER BY id;
TRUNCATE audit;
DELETE FROM ledger USING audit;
SELECT count(*) FROM ledger;
DROP TABLE other_ledger;
DROP TABLE ledger;
DROP FUNCTION announce();
DROP FUNCTION mark_events();
DROP FUNCTION bump();
DROP TABLE audit;
