-- Intervals: how they are read and printed, and what can be counted with them.

SELECT '1 year 2 mons 3 days 04:05:06.789'::interval AS a, interval '-1 day +2 hours' AS b, '1.5 hours'::interval AS c;
SELECT '2 weeks'::interval AS a, '1-2'::interval AS b, '-1-2 +3 -4:05:06'::interval AS c, '1 2:03'::interval AS d;
SELECT '@ 1 hour 30 mins ago'::interval AS a, 'P1Y2M3DT4H5M6.5S'::interval AS b, 'P-1D'::interval AS c, 'PT-5M'::interval AS d;
SELECT '1 day, 2:00:00'::interval AS a, '1d2h'::interval AS b, '5'::interval AS c, '1:02.5'::interval AS d, '0'::interval AS e;
SELECT '1 millennium 2 centuries 3 decades'::interval AS a, '1.5 years'::interval AS b, '1.5 months'::interval AS c,
  '0.7 weeks'::interval AS d, '1.0000015 seconds'::interval AS e, '3 ms 4 us'::interval AS f;
SELECT 'infinity'::interval AS a, '-infinity'::interval AS b, -'infinity'::interval AS c, 'infinity'::interval > '1000 years' AS d;
SELECT '1 foo'::interval;
SELECT ''::interval;
SELECT '1 day 2 days'::interval;
SELECT '1 hour 1:00'::interval;
SELECT '2147483648 days'::interval;
SELECT '178956971 years'::interval;
SELECT '1:60'::interval;
SELECT '9223372036854775808 microseconds'::interval;
SELECT '2147483647 months 2147483647 days 9223372036854775806 us'::interval AS longest,
  '-2147483648 months -2147483648 days -9223372036854775807 us'::interval AS shortest;

-- With fields behind it, a number needs no unit.
SELECT INTERVAL '1' DAY, INTERVAL '2' hour to minute, interval '1-2' YEAR TO MONTH, INTERVAL '-30' SECOND, INTERVAL '1 2:03' DAY TO MINUTE;
SELECT date '2024-01-31' + INTERVAL '1' MONTH AS a, INTERVAL '1' year AS "interval";
SELECT INTERVAL 'x' DAY;

-- The four styles, which change what is printed, and one of them also what is read
CREATE TABLE length (id int PRIMARY KEY, span interval);
INSERT INTO length VALUES (1, '1 year 2 mons'), (2, '3 days 04:05:06.5'), (3, '-1 year +2 days -00:00:01'), (4, '0'),
  (5, '-3 days -04:00'), (6, '1 mon'), (7, '30 days'), (8, '720:00'), (9, 'infinity'), (10, '-00:00:01'), (11, NULL),
  (12, '1 day -00:00:01'), (13, '-1 mon -1 day');
SELECT * FROM length ORDER BY id;
SET IntervalStyle = postgres_verbose;
SELECT * FROM length ORDER BY id;
SELECT span::text, '-1 2:00'::interval FROM length WHERE id < 4 ORDER BY id;
SET IntervalStyle = sql_standard;
SELECT * FROM length ORDER BY id;
SELECT '-1 2:00'::interval, '-1 day +2:00'::interval, '-1 year 2 mons'::interval;
SET IntervalStyle = iso_8601;
SELECT * FROM length ORDER BY id;
SELECT ARRAY[span, '1 day'], concat(span) FROM length WHERE id < 4 ORDER BY id;
RESET IntervalStyle;

-- 1 month, 30 days and 720 hours are equal, and print differently.
SELECT id, span FROM length ORDER BY span, id;
SELECT id FROM length WHERE span = '1 mon' ORDER BY id;
SELECT id FROM length WHERE span IN ('24 hours', '720 hours') ORDER BY id;
SELECT count(*), count(DISTINCT span), count(span) FROM length;
SELECT count(*) FROM length GROUP BY span ORDER BY 1;
SELECT DISTINCT span = '30 days' AS a FROM length ORDER BY a;
SELECT a.id, b.id FROM length a JOIN length b ON a.span = b.span AND a.id < b.id ORDER BY a.id, b.id;
SELECT span FROM length WHERE id IN (6, 7) UNION SELECT '720:00'::interval;
SELECT min(span), max(span) FROM length;
SELECT sum(span), avg(span) FROM length WHERE id < 9;
SELECT sum(span), avg(span) FROM length WHERE id > 20;
SELECT interval '1 day' = interval '24 hours' AS a, '1 day'::interval IS DISTINCT FROM '24:00' AS b,
  nullif('1 day'::interval, '24:00') AS c, greatest('1 mon'::interval, '30 days') AS d, least('1 mon'::interval, '31 days') AS e;

-- Sums, products and parts
SELECT interval '1 mon 2 days' + '3:00' AS a, interval '1 day' - interval '1 mon' AS b, -interval '1 mon -2 days' AS c;
SELECT interval '1 day' * 2 AS a, 1.5 * interval '1 mon' AS b, interval '1 day' / 3 AS c, interval '10 days' * '0.5' AS d;
SELECT interval '1 day' / 0;
SELECT interval '1000000 years' * 1000;
SELECT interval 'infinity' - interval 'infinity';
SELECT interval '1 day' * interval '1 day';
SELECT interval '1 day' + 1;
SELECT 1 - interval '1 day';
SELECT justify_days('35 days'), justify_hours('27 hours'), justify_interval('1 mon -1 hour'), justify_interval('-1 day 1 hour');
SELECT extract(epoch FROM interval '1 year 2 mons 3 days 04:05:06.789') AS a, extract(day FROM interval '40 days') AS b,
  extract(hours FROM interval '100:20') AS c, extract(quarter FROM interval '7 mons') AS d, date_part('second', interval '-1.5 s') AS e;
SELECT extract(dow FROM interval '1 day');
SELECT extract(foo FROM interval '1 day');
SELECT date_trunc('hour', interval '3 days 04:05:06') AS a, date_trunc('year', interval '30 mons') AS b, date_trunc('quarter', interval '5 mons') AS c;
SELECT date_trunc('week', interval '3 days');

-- Days and moments. The 31st becomes the last day of a shorter month, before the days are counted.
SELECT date '2024-01-31' + interval '1 month' AS a, timestamp '2023-01-30 10:00' + interval '1 month 1 day' AS b,
  interval '1 year' + date '2024-02-29' AS c, timestamp '2024-03-31' - interval '1 month' AS d;
SELECT timestamp '2024-03-01 10:00' - timestamp '2024-02-28 12:30' AS a, timestamp '2024-02-28' - date '2024-03-01' AS b,
  date '2024-03-01' - date '2024-02-28' AS c, timestamptz '2024-03-01 00:00+01' - '2024-03-01 00:00+00' AS d;
SELECT timestamp '2024-01-01' + '1 day', '1 day' + timestamp '2024-01-01', '1 day' + interval '1 day';
SELECT date '2024-01-01' + '1 day';
SELECT date '2024-01-01' - 'infinity'::interval AS a, 'infinity'::timestamp - timestamp '2024-01-01' AS b, 'infinity'::date + interval '1 day' AS c;
SELECT 'infinity'::timestamp - 'infinity'::timestamp;
SELECT 'infinity'::timestamp - 'infinity'::interval;
SELECT timestamp '294276-12-31' + interval '1 day';
SELECT date '5874897-12-31' + interval '1 day';
SELECT timestamp '294276-12-31' - timestamp '4714-11-24 BC';
SELECT age(timestamp '2024-03-01', timestamp '2023-01-31') AS a, age(date '2023-01-31', '2024-03-01') AS b,
  age(timestamp 'infinity', timestamp '2024-01-01') AS c, age(current_date::timestamp) AS d;
SELECT now() - interval '1 day' < now() AS a, now() - now() AS b, statement_timestamp() - now() AS c, clock_timestamp() - now() < '1 min' AS d;
SELECT date(timestamp '2024-01-31 23:59') + interval '1 day' AS a, date('2024-01-31') AS date, date(now()) = current_date AS b;
BEGIN;
SELECT count(*) FROM generate_series(1, 20000) WHERE statement_timestamp() < now();
SELECT now() < statement_timestamp() AS a, statement_timestamp() < clock_timestamp() AS b;
COMMIT;

-- A day is a day of the session's zone, also where its clocks are changed, and 24 hours are not.
SET TimeZone = 'America/New_York';
SELECT timestamptz '2024-03-09 12:00' + interval '1 day' AS a, timestamptz '2024-03-09 12:00' + interval '24 hours' AS b,
  timestamptz '2024-03-10 01:30' + interval '1 hour' AS c, timestamptz '2024-10-10 01:30' + interval '1 mon' AS d;
SELECT timestamptz '2024-03-11' - timestamptz '2024-03-10' AS a, age(timestamptz '2024-03-11', '2024-03-10') AS b,
  date '2024-03-10' + interval '3 hours' - timestamptz '2024-03-10' AS c;
SELECT d, d::date AS day FROM generate_series('2024-03-09'::timestamptz, '2024-03-12', '1 day') AS d;
SELECT d FROM generate_series('2024-11-03'::timestamptz, '2024-11-03 03:00', '1 hour') AS d;
RESET TimeZone;

-- generate_series adds the interval to the time before, so a month can end on other days.
SELECT * FROM generate_series('2024-01-31'::timestamp, '2024-05-01', '1 month') AS d (at);
SELECT * FROM generate_series('2024-01-31'::timestamp, '2023-11-01', '-1 month');
SELECT d::date AS day, count(v.at) FROM generate_series(date '2024-01-30', '2024-02-02', '1 day') AS d
  LEFT JOIN (VALUES (timestamptz '2024-01-31 10:00+00'), ('2024-01-31 23:59+00'), ('2024-02-02 00:00+00')) AS v (at)
  ON v.at >= d AND v.at < d + interval '1 day' GROUP BY 1 ORDER BY 1;
SELECT n, d FROM (VALUES (0), (2)) AS v (n), generate_series(timestamp '2024-01-01', timestamp '2024-01-01' + n * interval '1 day', '18 hours') AS d;
SELECT * FROM generate_series('2024-01-01'::timestamp, '2024-01-02', '12 hours') WITH ORDINALITY AS g (at, n);
SELECT count(*) FROM generate_series('2024-01-01'::timestamp, '2024-01-02', '-12 hours');
SELECT count(*) FROM generate_series('2024-01-01'::timestamp, NULL, '0');
SELECT * FROM generate_series('2024-01-01'::timestamp, '2024-01-02', '1 month -30 days');
SELECT * FROM generate_series('2024-01-01'::timestamp, '2024-01-02', 'infinity');
SELECT * FROM generate_series('294276-12-30'::timestamp, '294276-12-31', '1 day');
SELECT * FROM generate_series('2024-01-01', '2024-01-02', '1 day');
SELECT * FROM generate_series('10:00'::time, '12:00', '1 hour');

-- In tables
CREATE TABLE job (id serial PRIMARY KEY, every interval NOT NULL DEFAULT '1 day' CHECK (every > '00:01'), pauses interval[], ends timestamptz);
INSERT INTO job (pauses, ends) VALUES ('{"1 day 02:00",00:30}', '2024-01-31 12:00+00');
INSERT INTO job (every, ends) VALUES ('1 mon', '2024-01-31 12:00+00'), (interval '5 min' * 3, NULL);
INSERT INTO job (every) VALUES ('10 s');
INSERT INTO job (every) VALUES (5);
SELECT id, every, pauses, pauses[2] * 2 AS twice, ends + every AS next FROM job ORDER BY id;
UPDATE job SET every = every + '1 hour' WHERE ends IS NOT NULL RETURNING id, every;
SELECT every, count(*) FROM job GROUP BY every HAVING every > '1 hour' ORDER BY every;
SELECT id FROM job WHERE ends - every < timestamptz '2024-01-01' ORDER BY id;
ALTER TABLE job DROP CONSTRAINT job_every_check, ALTER every TYPE text;
SELECT every, every::interval / 2 AS half FROM job ORDER BY id;
PREPARE later (interval) AS SELECT date '2024-01-01' + $1, $1::text;
EXECUTE later ('1 mon 1 day');
EXECUTE later (interval '1 hour' * 25);
SELECT pg_typeof(interval '1 day'), '1 day'::interval::text || '!', CAST(NULL AS interval) IS NULL AS a;
SELECT coalesce(NULL, interval '1 day') AS a, CASE WHEN true THEN '2 days' ELSE interval '1 day' END AS b;
SELECT 5::interval;
SELECT interval '1 day'::int;

-- ISO 8601 calendar and clock fields also have compact and separated forms.
SELECT 'P1-2'::interval, 'P1-2-3T4:5:6'::interval, 'P00010203T040506'::interval;
SELECT 'P1.5'::interval, 'P1-13'::interval, 'P-1-2'::interval, 'P1-2--3'::interval;
SELECT 'P1Y2MT03:04:05.25'::interval, 'P00010203T4H'::interval, 'P00010203.5'::interval;
SELECT 'PT12'::interval, 'PT1234'::interval, 'PT123456.7'::interval, 'PT-1:2:3'::interval;
SELECT 'PT1:60'::interval, 'P1.5-2.5-3.5'::interval, 'P1e2Y'::interval, 'PT1.2e+3S'::interval;
SELECT '1-1.2'::interval, '1-1.5 days'::interval, '1-1.5 02:00'::interval, '1::2'::interval;
SELECT 'P1-2-'::interval;
SELECT 'P1Y2'::interval;
SELECT 'PT1:2:3:4'::interval;
SELECT 'PT12:'::interval;
SELECT '-1-1.2'::interval;
SELECT '1-12.3'::interval;
