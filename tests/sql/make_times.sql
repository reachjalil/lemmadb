-- Dates, times and intervals that are made of numbers

SELECT make_date(2026, 12, 23) AS a, make_date(-44, 3, 15) AS b, make_date('2024', 2::smallint, '29') AS c, make_date(2026, NULL, 1) AS d;
SELECT make_date(2026, 2, 29);
SELECT make_date(2026, -1, 5);
SELECT make_date(0, 1, 1);
SELECT make_date(6000000, 1, 1);
SELECT make_date(-4714, 11, 23);
SELECT make_date(1.5, 2, 3);
SELECT make_time(8, 15, 23.5) AS a, make_time(24, 0, 0) AS b, make_time(10, 0, 60) AS c, make_time(1, 2, 0.00001234567) AS d;
SELECT make_time(25, 0, 0);
SELECT make_time(10, 60, 0);
SELECT make_time(24, 0, 0.1);
SELECT make_time(10, 0, 'nan');
SELECT make_time(10, 0, 1234567.89);
SELECT make_time(10, 0, -0.0000123456789);
SELECT make_timestamp(2026, 12, 23, 10, 15, 23.5) AS a, make_timestamp(2026, 12, 23, 24, 0, 0) AS b, make_timestamp(-44, 3, 15, 1, 2, 3) AS c;
SELECT make_timestamp(2026, 2, 30, 1, 2, 3);
SELECT make_timestamp(2026, 2, 3, 25, 2, 3);
SELECT make_timestamp(294276, 12, 31, 24, 0, 0);
SELECT to_timestamp(0) AS a, to_timestamp(1766484923.123456) AS b, to_timestamp(-1.5) AS c, to_timestamp('-infinity') AS d,
  to_timestamp(extract(epoch FROM timestamptz '2026-12-23 10:15:23.5+00')) AS e;
SELECT to_timestamp('nan');
SELECT to_timestamp(9224318015999) AS a, to_timestamp(-210866803200) AS b;
SELECT to_timestamp(9224318016000);
SELECT to_timestamp(-210866803201);

-- The clocks of the session's zone show these.
SET TimeZone = 'America/New_York';
SELECT to_timestamp(0) AS a, make_timestamptz(2026, 3, 8, 2, 30, 0) AS b, make_timestamptz(2026, 11, 1, 1, 30, 0) AS c;
RESET TimeZone;

-- The arguments of make_interval can have names, and those that aren't there are 0.
SELECT make_interval() AS a, make_interval(1, 2, 3, 4, 5, 6, 7.5) AS b, make_interval(1, 2) AS c;
SELECT make_interval(days => 10) AS a, make_interval(secs => 1.5, days => '2') AS b, make_interval(1, mins := 90) AS c,
  make_interval(days => NULL) AS d;
SELECT make_interval(days => 2, 1);
SELECT make_interval(days => 1, days => 2);
SELECT make_interval(1, years => 2);
SELECT make_interval(day => 2);
SELECT make_interval(days => 1.5);
SELECT make_interval(years => 178956971);
SELECT make_interval(secs => 1e13);
SELECT make_interval(secs => 1e308);
SELECT lower(a => 'B');
SELECT sum(a => 1);
SELECT make_interval("Days" => 1), make_interval(DAYS => 1);
SELECT public.make_interval(days => 1);
SELECT make_interval(DISTINCT days => 1);
CREATE TABLE lent (id int, since date DEFAULT make_date(2026, 1, 2), until interval DEFAULT make_interval(days => 3, hours => 1));
INSERT INTO lent VALUES (1, DEFAULT, DEFAULT), (2, '2026-01-31', '1 mon') RETURNING *, since + until AS back;
PREPARE late (int) AS SELECT id FROM lent WHERE since + until < timestamp '2026-02-01' + make_interval(days => $1) ORDER BY id;
EXECUTE late (0);
EXECUTE late (30);
SELECT pg_get_expr(adbin, adrelid) FROM pg_attrdef WHERE adrelid = 'lent'::regclass ORDER BY adnum;
DROP TABLE lent;
