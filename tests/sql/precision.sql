-- How many digits of a second a column keeps.
CREATE TABLE visit (id int PRIMARY KEY, s timestamp(0), m timestamp(3) without time zone, u timestamptz(6),
  z timestamp(3) with time zone DEFAULT '2024-01-01 00:00:00.0005+00', t timestamptz(1), any_ timestamp);
INSERT INTO visit (id, s, m, u, t, any_) VALUES
  (1, '2024-02-29 12:00:00.5', '2024-02-29 12:00:00.1235', '2024-02-29 12:00:00.123456+01', '2024-02-29 23:59:59.95+00', '2024-02-29 12:00:00.123456'),
  (2, '2024-02-29 12:00:00.499999', '2024-02-29 12:00:00.123499', '2024-02-29 12:00:00Z', '2024-02-29 23:59:59.949999+00', NULL),
  (3, 'infinity', '-infinity', 'infinity', '-infinity', 'infinity'),
  (4, NULL, NULL, NULL, NULL, NULL);
SELECT * FROM visit ORDER BY id;

-- A half goes away from the beginning of 2000, on both sides of it.
SELECT '2000-01-01 00:00:00.5'::timestamp(0), '1999-12-31 23:59:59.5'::timestamp(0), '1999-12-31 23:59:59.500001'::timestamp(0);
SELECT '1999-12-31 23:59:59.9995'::timestamp(3), '1999-12-31 23:59:59.999500+00'::timestamptz(3), '1999-12-31 23:59:59.999501+00'::timestamptz(3);
SELECT '0044-03-15 10:20:30.45 BC'::timestamp(1), '0044-03-15 10:20:30.450001 BC'::timestamp(1), '2023-12-31 23:59:59.95'::timestamp(1);
SELECT timestamp(2) '2024-01-01 10:00:00.125', timestamp(2) with time zone '2024-01-01 10:00:00.125Z',
  timestamptz(2) '2024-01-01 10:00:00.115+00', timestamp(6) without time zone '2024-01-01 10:00:00.1234565';

-- From one type to another, and from a column of one to a column of another.
SELECT any_::timestamp(3), any_::timestamp(3)::timestamp(6), m::timestamp(1), s::timestamp, u::timestamp(4), m::date FROM visit WHERE id = 1;
SELECT '2024-02-29'::date::timestamp(0), any_::timestamptz(2), u::timestamptz(0)::text FROM visit WHERE id = 1;
INSERT INTO visit (id, s, m, u) SELECT id + 10, any_, u, any_ FROM visit WHERE id = 1 RETURNING s, m, u;
UPDATE visit SET s = any_ WHERE id IN (1, 2) RETURNING id, s;
SELECT count(*) FROM visit WHERE m = '2024-02-29 12:00:00.1235';
SELECT id FROM visit WHERE m = '2024-02-29 12:00:00.124' ORDER BY id;
SELECT id FROM visit WHERE m = any_::timestamp(3) ORDER BY id;
SELECT pg_typeof(m), pg_typeof(z), pg_typeof(m::timestamp(1)) FROM visit WHERE id = 1;
SELECT max(m), min(z), count(DISTINCT t) FROM visit WHERE id < 3;
SELECT coalesce(m, any_), CASE WHEN id = 1 THEN m ELSE any_ END, greatest(m, any_) FROM visit WHERE id = 1;
SELECT m FROM visit WHERE id = 1 UNION SELECT any_ FROM visit WHERE id = 1 ORDER BY 1;

-- Two times that are the same with fewer digits are the same for a key.
CREATE TABLE once (at timestamp(0) UNIQUE, z timestamptz(3) PRIMARY KEY);
INSERT INTO once VALUES ('2024-01-01 10:00:00.4', '2024-01-01 10:00:00.0004Z');
INSERT INTO once VALUES ('2024-01-01 10:00:00.1', '2024-01-01 11:00:00Z');
INSERT INTO once VALUES ('2024-01-01 10:00:00.6', '2024-01-01 10:00:00.0001Z');
INSERT INTO once VALUES ('2024-01-01 10:00:00.2', '2024-01-01 12:00:00Z') ON CONFLICT (at) DO UPDATE SET z = excluded.z RETURNING *;
SELECT * FROM once WHERE at = '2024-01-01 10:00:00.2';
SELECT * FROM once WHERE at = '2024-01-01 10:00:00.2'::timestamp(0);

-- An array keeps the digits of its entries.
CREATE TABLE visits (at timestamp(1)[], z timestamptz(0) ARRAY);
INSERT INTO visits VALUES ('{2024-01-01 10:00:00.25,NULL}', ARRAY['2024-01-01 10:00:00.5Z'::timestamptz]) RETURNING *;
SELECT '{2024-01-01 10:00:00.25}'::timestamp[]::timestamp(1)[], ARRAY['2024-01-01'::date]::timestamp(0)[], at[1]::timestamp(0), z || now()::timestamptz(0) IS NULL FROM visits;

-- The digits of a column that is there. Its rows are rounded, or stay as they are.
CREATE TABLE log (id int, at timestamp DEFAULT '2024-01-01 00:00:00.123456', until timestamptz(1));
INSERT INTO log (id, until) VALUES (1, '2024-01-01 00:00:00.25Z');
INSERT INTO log VALUES (2, '2024-01-01 00:00:00.9999', '2024-01-01 00:00:00.35Z');
ALTER TABLE log ALTER at TYPE timestamp(3), ALTER until TYPE timestamptz;
INSERT INTO log (id, until) VALUES (3, '2024-01-01 00:00:00.25Z');
SELECT * FROM log ORDER BY id;
ALTER TABLE log ALTER COLUMN at SET DATA TYPE timestamptz(0), ADD more timestamp(2) DEFAULT '2024-01-01 00:00:00.555', ALTER until TYPE date;
SELECT * FROM log ORDER BY id;
ALTER TABLE log ADD CONSTRAINT late CHECK (at >= '2024-01-01 00:00:00.4Z');
INSERT INTO log VALUES (4, '2024-01-01 00:00:00.45Z');
INSERT INTO log VALUES (4, '2024-01-01 00:00:00.55Z') RETURNING at;

-- The time at which the transaction began.
CREATE TABLE stamp (a timestamptz(3) DEFAULT current_timestamp(3), b timestamp(0) DEFAULT localtimestamp(0),
  c timestamptz DEFAULT current_timestamp(0), d timestamp DEFAULT localtimestamp, e timestamptz DEFAULT now());
BEGIN;
INSERT INTO stamp DEFAULT VALUES;
SELECT a = now()::timestamptz(3), b = now()::timestamp(0), c = e::timestamptz(0), d = e::timestamp, e = current_timestamp FROM stamp;
COMMIT;
SELECT current_timestamp(6) = now(), localtimestamp(6) = now()::timestamp, current_timestamp(2) = now()::timestamptz(2),
  pg_typeof(current_timestamp(2)), pg_typeof(localtimestamp), pg_typeof(localtimestamp(2));
SELECT current_timestamp(0) IS NULL AS a, localtimestamp(1) IS NULL AS b, length(current_timestamp(0)::text);

SELECT '2024-01-01'::timestamp(-1);
SELECT '2024-01-01'::timestamp();
SELECT '2024-01-01'::timestamp(3, 2);
SELECT '2024-01-01'::timestamp('3');
SELECT '2024-01-01'::timestamptz(3) without time zone;
SELECT '2024-01-01'::timestamp(3) with zone;
SELECT '2024-01-01'::date(3);
SELECT current_timestamp();
SELECT current_timestamp(-1);
SELECT current_timestamp(NULL);
SELECT current_timestamp(1 + 1);
SELECT localtimestamp();
