-- time: a time of day, in microseconds since midnight. 24:00:00 is one too, and the last.
SELECT time '04:05:06.789' AS a, time '040506' AS b, time '04:05 PM' AS c, time '24:00' AS d, '2026-12-23 10:15+02'::time AS e;
SELECT time(0) '10:00:00.5' AS a, time(3) without time zone '10:00:00.12345' AS b, '23:59:59.6'::time(0) AS c, CAST('10:00:00.55' AS time(1)) AS d;
SELECT '24:01'::time;
SELECT time '12:60';
SELECT time 'not time';
SELECT ''::time;
SELECT time '2026-12-23T10:15:00Z';
SELECT pg_typeof(time '10:00'), pg_typeof(time(2) '10:00'), pg_typeof('{10:00}'::time[]);

-- The time that the clocks of the session's zone show
SELECT localtime = now()::time AS a, localtime(0) = now()::time(0) AS b, 'now'::time = localtime AS c, pg_typeof(localtime), pg_typeof(localtime(2));
SELECT localtime();
SELECT localtime IS NULL, localtime(1) IS NULL;
SET TIME ZONE 'Asia/Tokyo';
SELECT '2026-12-23 10:15:30.5+00'::timestamptz::time, '2026-12-23 20:15+00'::timestamptz::time, '2026-12-23 10:15'::timestamp::time;
SELECT localtime = (now() AT TIME ZONE 'Asia/Tokyo')::time AS tokyo, date '2026-12-23' + time '09:00' = '2026-12-23 00:00Z'::timestamptz AS morning;
RESET TIME ZONE;

-- Casts. A date has no time, and infinity has none that anybody knows.
SELECT time '10:00'::text, '10:00'::text::time, time '10:00:00.55'::time(1), '10:00:00.55'::varchar::time(1), time '10:00'::char(5), time '24:00'::time(3);
SELECT time '10:00'::interval, time '24:00'::interval, interval '-1 hour'::time, interval '1 month 25 hours'::time, interval '24 hours'::time;
SELECT timestamp '1999-12-31 23:15:00.5'::time, timestamp '0044-03-15 10:15 BC'::time;
SELECT timestamp 'infinity'::time, timestamptz '-infinity'::time, NULL::time;
SELECT interval 'infinity'::time;
SELECT date '2026-12-23'::time;
SELECT time '10:00'::date;
SELECT time '10:00'::timestamp;
SELECT 5::time;
SELECT time '10:00'::integer;

-- With an interval it goes on around midnight, and only the hours count. With a date it is a timestamp.
SELECT time '10:00' + interval '15 hours' AS a, time '10:00' - interval '1 month 11 hours' AS b, interval '1 day 90 minutes' + time '23:00' AS c, time '24:00' + interval '0' AS d;
SELECT time '10:00' + '1 hour' AS a, '1 hour' + time '10:00' AS b, time '10:00' - '09:00' AS c, '12:00' - time '10:00' AS d;
SELECT time '01:00' - time '23:00' AS a, time '24:00' - time '00:00' AS b, time '10:00' * 2 AS c, time '10:00' / 4 AS d, 1.5 * time '10:00' AS e, - time '10:00' AS f;
SELECT date '2026-12-23' + time '10:15' AS a, time '24:00' + date '2026-12-31' AS b, date '2026-12-23' - time '01:00' AS c, date 'infinity' + time '10:00' AS d;
SELECT timestamp '2026-12-23' + time '01:00' AS a, time '01:00' + timestamptz '2026-12-23' AS b, timestamp '2026-12-23' - time '01:00' AS c, interval '1 day' - time '01:00' AS d;
SELECT time '10:00' + time '01:00';
SELECT time '10:00' + interval 'infinity';
SELECT time '10:00' - interval '-infinity';
SELECT time '10:00' + 5;
SELECT time '10:00' % 2;
SELECT date '2026-12-23' + '10:00';

-- Its parts
SELECT extract(hour FROM time '24:00') AS a, extract(minute FROM time '10:15:30.5') AS b, extract(second FROM time '10:15:30.5') AS c,
  extract(milliseconds FROM time '10:15:30.5') AS d, extract(microseconds FROM time '10:15:30.5') AS e, extract(epoch FROM time '10:15:30.5') AS f;
SELECT date_part('hour', time '10:15:30.5') AS a, date_part('second', time '10:15:30.5') AS b, date_part('epoch', time '24:00') AS c;
SELECT date_trunc('hour', time '10:15:30.5') AS a, pg_typeof(date_trunc('hour', time '10:15:30.5')) AS b;
SELECT extract(day FROM time '10:15');
SELECT extract(timezone FROM time '10:15');
SELECT extract(shift FROM time '10:15');
SELECT date_part('year', time '10:15');

-- Compared
SELECT time '10:00' = '10:00:00.0' AS a, time '10:00' < '9:00' AS b, time '10:00' = interval '10 hours' AS c, time '10:00' BETWEEN '09:00' AND '10:00' AS d, time '10:00' IN ('09:00', '10:00') AS e;
SELECT greatest(time '10:00', '11:00') AS a, nullif(time '10:00', '10:00') AS b, coalesce(NULL::time, '10:00') AS c, CASE WHEN true THEN time '10:00' ELSE '11:00' END AS d;
SELECT time '10:00' = ANY ('{09:00,10:00}') AS a, time '10:00' > ALL (ARRAY[time '09:00', '09:30']) AS b, time '10:00' IS DISTINCT FROM NULL AS c;
SELECT time '10:00' = timestamp '2026-12-23 10:00';
SELECT time '10:00' = 10;
SELECT coalesce(NULL::time, now()::time - interval '1 hour') IS NULL;

-- In a table, also as a key. `time` can be the name of a column.
CREATE TABLE shift (time time PRIMARY KEY, ends time(0) NOT NULL DEFAULT '17:30:00.6', break time[], paid interval);
INSERT INTO shift VALUES ('09:00', '17:00', '{10:30,12:00}', time '08:00'), ('00:00', '08:00:00.5', NULL, '7 hours'),
  ('24:00', DEFAULT, '{}', NULL), (timestamp '2026-12-23 06:15', interval '14 hours', '{24:00}', NULL);
SELECT * FROM shift ORDER BY time;
SELECT time FROM shift WHERE time >= '06:15' AND time < '24:00' ORDER BY time DESC;
SELECT time, ends - time AS hours FROM shift WHERE time = '09:00';
UPDATE shift SET ends = ends + interval '30 minutes', break = break || time '15:00' WHERE time = '09:00' RETURNING *;
INSERT INTO shift VALUES ('2026-12-23'::date);
INSERT INTO shift VALUES (5);
SELECT min(time), max(time), sum(ends - time), sum(time), avg(time), count(DISTINCT time) FROM shift;
SELECT array_agg(time ORDER BY time DESC), string_agg(time::text, ' ' ORDER BY time) FROM shift;
SELECT ends, count(*) FROM shift GROUP BY ends ORDER BY ends;
SELECT s.time FROM shift s JOIN shift o ON o.time + interval '6 hours 15 minutes' = s.time ORDER BY 1;
CREATE INDEX ON shift (ends);
SELECT time FROM shift WHERE ends = '17:30';
SELECT attname, format_type(atttypid, atttypmod), atttypmod FROM pg_attribute WHERE attrelid = 'shift'::regclass AND attnum > 0 ORDER BY attnum;
SELECT typname, typlen, typcategory, typarray FROM pg_type WHERE oid IN ('time'::regtype, 'time[]'::regtype) ORDER BY oid;
DROP TABLE shift;

-- As parameters
PREPARE later (time) AS SELECT $1 + interval '1 hour' AS later;
EXECUTE later ('23:30');
EXECUTE later (interval '3 hours');
EXECUTE later (5);
PREPARE each AS SELECT $1::time, $2 + time '10:00', time '10:00' - $3;
EXECUTE each ('11:00', '1 hour', '09:00');

-- Empty minutes and seconds between clock separators mean zero.
SELECT '2024-02-29 12::45'::timestamp, '12:'::time, '12::'::time, '12:05:'::time;
SELECT '12::45.5'::time, '01:02:.5'::time, '12:.5'::time, '24::00'::time;
SELECT '12::61'::time;
SELECT '12:::45'::time;
