-- Time zones: which one a session has, and what goes by it. Only places and years about which all versions of the rules
-- agree.

-- Names count however their letters are written. A number says how many hours the zone is ahead of UTC.
SHOW TimeZone;
SET TimeZone TO 'america/new_york';
SHOW TimeZone;
SET TIME ZONE 'etc/gmt+3';
SHOW TIME ZONE;
SET TIME ZONE "Asia/Tokyo";
SHOW TIME ZONE;
SET TIME ZONE -7;
SHOW TIME ZONE;
SET TimeZone = 5.5;
SHOW TimeZone;
SET TimeZone = '1e1';
SHOW TimeZone;
SET TIME ZONE INTERVAL '-08:00' HOUR TO MINUTE;
SHOW TIME ZONE;
SELECT '2024-07-01 12:00:00+00'::timestamptz;
SET TIME ZONE INTERVAL '00:20' HOUR TO MINUTE;
SHOW TIME ZONE;
-- Behind a name, and in a text with a point between hours and minutes, it says how far UTC is ahead of the zone.
SET TimeZone TO '+05:30';
SHOW TimeZone;
SELECT '2024-07-01 12:00:00+00'::timestamptz;
SET TimeZone TO 'utc+25';
SHOW TimeZone;
SELECT '2024-07-01 12:00:00+00'::timestamptz;
SET TimeZone TO '<+03>-3';
SELECT '2024-07-01 12:00:00+00'::timestamptz;
SELECT set_config('TimeZone', 'asia/tokyo', false), current_setting('timezone');
SELECT '2024-07-01 12:00:00+00'::timestamptz;
RESET TIME ZONE;
SHOW TimeZone;

-- There is no such zone.
SET TimeZone TO 'Mars/Phobos';
SET TimeZone TO '';
SET TimeZone TO ' UTC';
SET TimeZone TO 'PST';
SET TimeZone TO 'America';
SET TimeZone TO 'America/';
SET TimeZone TO 'zone.tab';
SET TimeZone TO '../zoneinfo/UTC';
SET TimeZone TO '/etc/localtime';
SET TimeZone TO 168;
SET TimeZone TO 'inf';
SET TimeZone TO UTC, GMT;
SELECT set_config('TimeZone', 'Mars/Phobos', false);
SHOW TimeZone;

-- What a time shows, and which moment a text means
SET TimeZone TO 'America/New_York';
SELECT '2024-07-01 12:00:00'::timestamptz, '2024-01-01 12:00:00'::timestamptz, '2024-07-01'::timestamptz;
SELECT '2024-07-01 12:00:00+00'::timestamptz, '2024-07-01 12:00:00+05:30'::timestamptz, '2024-07-01 12:00:00Z'::timestamptz;
SELECT '1850-01-01'::timestamptz, '1883-11-18 12:00:00'::timestamptz, '4713-01-01 BC'::timestamptz;
SELECT '2500-07-01'::timestamptz, '2500-01-01'::timestamptz, '294276-07-01'::timestamptz;
SELECT 'infinity'::timestamptz, '-infinity'::timestamptz, 'epoch'::timestamptz;
SELECT '294276-12-31 23:59:59.999999'::timestamptz;
SELECT '4714-11-24 00:00:00 BC'::timestamptz;
SELECT '4714-11-24 00:00:00+00 BC'::timestamptz;
-- Clocks skip an hour in spring, and have one twice in autumn.
SELECT '2024-03-10 01:59:59.999999'::timestamptz, '2024-03-10 02:30:00'::timestamptz, '2024-03-10 03:00:00'::timestamptz;
SELECT '2024-11-03 00:59:59'::timestamptz, '2024-11-03 01:30:00'::timestamptz, '2024-11-03 01:30:00-04'::timestamptz;

-- A zone in the text itself
SELECT '2024-07-01 12:00:00 europe/oslo'::timestamptz, '2024-07-01 12:00:00 Asia/Tokyo'::timestamptz;
SELECT '2024-07-01 America/New_York'::timestamptz, '2024-07-01 12:00:00 PM Asia/Kolkata'::timestamptz;
SELECT '2024-07-01 12:00:00 UTC+3'::timestamptz, '2024-07-01 12:00:00 GMT-05:30'::timestamptz;
SELECT '2024-07-01 12:00:00 EST'::timestamptz, '2024-07-01 12:00:00 zulu'::timestamptz, '2024-07-01 12:00:00EDT'::timestamptz;
SELECT '2024-07-01 12:00:00 Asia/Tokyo BC'::timestamptz;
SELECT '2024-07-01 12:00:00 Mars/Phobos'::timestamptz;
-- A date and a timestamp have none, but they look at it.
SELECT '2024-07-01 23:00:00 Asia/Tokyo'::timestamp, '2024-07-01 23:00:00-08'::date, '2024-07-01 +05'::date;
SELECT '2024-07-01 23:00:00 Mars/Phobos'::timestamp;

-- An abbreviation means what it means in the zone of the session.
SELECT '2024-07-01 12:00:00 LMT'::timestamptz, '2024-07-01 12:00:00 CST'::timestamptz, '2024-07-01 12:00:00 IST'::timestamptz;
SET TimeZone TO 'Asia/Shanghai';
SELECT '2024-07-01 12:00:00 CST'::timestamptz, '1988-07-01 12:00:00 CDT'::timestamptz, '2024-07-01 12:00:00 CDT'::timestamptz;
SET TimeZone TO 'Asia/Kolkata';
SELECT '2024-07-01 12:00:00 IST'::timestamptz, '1943-07-01 12:00:00'::timestamptz, '1800-01-01'::timestamptz;
SET TimeZone TO 'Europe/Dublin';
SELECT '2024-07-01 12:00:00 IST'::timestamptz, '2024-01-01 12:00:00 IST'::timestamptz, '2024-07-01 12:00:00 GMT'::timestamptz;

-- From one type to another by what the clocks show
SET TimeZone TO 'America/New_York';
SELECT '2024-07-01'::date::timestamptz, '2024-07-01 02:00:00+00'::timestamptz::date;
SELECT '2024-07-01 02:00:00+00'::timestamptz::timestamp, '2024-07-01 02:00:00'::timestamp::timestamptz;
SELECT 'infinity'::date::timestamptz, 'infinity'::timestamptz::timestamp, '-infinity'::timestamptz::date;
SELECT '2024-11-03 05:30:00+00'::timestamptz::timestamptz(0), '2024-11-03 05:30:00+00'::timestamptz::timestamp::timestamptz;
SELECT '294276-12-31 23:00:00'::timestamp::timestamptz;
SELECT '4714-11-24 03:00:00+00 BC'::timestamptz::timestamp;
SELECT '2024-07-01'::date = '2024-07-01'::timestamptz AS a, '2024-07-01'::date < '2024-07-01 02:00:00+00'::timestamptz AS b,
  '2024-07-01'::timestamp = '2024-07-01 04:00:00+00'::timestamptz AS c, '5874897-12-31'::date > '294276-12-31'::timestamptz AS d;
SELECT '{2024-07-01 12:00:00+00,2024-01-01}'::timestamptz[], '{2024-07-01 12:00:00+00}'::timestamptz[]::timestamp[],
  '{2024-07-01}'::date[]::timestamptz[], ARRAY['2024-07-01 12:00:00+00'::timestamptz]::text[];
SELECT array_to_string('{2024-07-01 12:00:00+00,NULL}'::timestamptz[], '|', '-'),
  array_to_string(ARRAY['2024-07-01 12:00:00+00'::timestamptz], ',');
SELECT '2024-07-01 12:00:00+00'::timestamptz || '', concat('2024-07-01 12:00:00+00'::timestamptz), '2024-07-01'::timestamptz::text;
SELECT now()::date = current_date AS a, now()::timestamp = localtimestamp AS b, now() = current_timestamp AS c;

-- AT TIME ZONE goes both ways.
SELECT '2024-07-01 12:00:00+00'::timestamptz AT TIME ZONE 'Europe/Oslo', '2024-07-01 12:00:00'::timestamp AT TIME ZONE 'Europe/Oslo';
SELECT '2024-07-01' AT TIME ZONE 'UTC', '2024-07-01'::date AT TIME ZONE 'UTC';
SELECT '2024-07-01 12:00:00+00'::timestamptz AT TIME ZONE 'UTC' AT TIME ZONE 'Asia/Tokyo' AT TIME ZONE 'asia/kolkata' AS thrice;
SELECT '2024-07-01 12:00:00'::timestamptz AT LOCAL, '2024-07-01 12:00:00'::timestamp AT LOCAL, '2024-07-01'::date AT LOCAL;
SELECT timezone('UTC', '2024-07-01 12:00:00'::timestamptz), timezone('2024-07-01 12:00:00'::timestamptz), timezone('2024-07-01 12:00:00'::timestamp);
-- In it, a number always says how far UTC is ahead.
SELECT '2024-07-01 12:00:00'::timestamp AT TIME ZONE '5' AS a, '2024-07-01 12:00:00'::timestamp AT TIME ZONE '+05:30' AS b,
  '2024-07-01 12:00:00'::timestamp AT TIME ZONE '-3' AS c, '2024-07-01 12:00:00'::timestamp AT TIME ZONE 'z' AS d,
  '2024-07-01 12:00:00'::timestamp AT TIME ZONE 'est' AS e;
SELECT 'infinity'::timestamptz AT TIME ZONE 'Asia/Tokyo', now() AT TIME ZONE NULL, NULL AT TIME ZONE 'UTC';
SELECT at AT TIME ZONE zone FROM (VALUES ('2024-07-01 12:00:00+00'::timestamptz, 'UTC'), ('2024-07-01 12:00:00+00', 'Asia/Tokyo')) t (at, zone);
-- It binds more tightly than all signs but a cast.
SELECT ('2024-07-07 23:00:00+00'::timestamptz AT TIME ZONE 'Europe/Oslo')::date, '2024-07-07' AT TIME ZONE 'UTC'::text || '!' AS b;
SELECT now() AT TIME ZONE 'Mars';
SELECT now() AT TIME ZONE '';
SELECT now() AT TIME ZONE '168';
SELECT 1 AT TIME ZONE 'UTC';
SELECT now() AT TIME ZONE 5;
SELECT '294276-12-31 23:00:00'::timestamp AT TIME ZONE '5';
SELECT '294276-12-31 23:00:00+00'::timestamptz AT TIME ZONE '-5';
SELECT '4714-11-24 00:00:00 BC'::timestamp AT TIME ZONE '-5';
SELECT '4714-11-24 00:00:00+00 BC'::timestamptz AT TIME ZONE '5';

-- Parts of a time, and when they began
SELECT extract(hour FROM '2024-07-01 02:00:00+00'::timestamptz), extract(day FROM '2024-07-01 02:00:00+00'::timestamptz),
  extract(epoch FROM '2024-07-01 02:00:00+00'::timestamptz), date_part('dow', '2024-07-01 02:00:00+00'::timestamptz);
SELECT extract(timezone FROM '2024-07-01'::timestamptz), extract(timezone_hour FROM '2024-01-01'::timestamptz),
  extract(timezone_minute FROM '1850-01-01'::timestamptz), date_part('timezone', '1850-01-01'::timestamptz);
SELECT extract(timezone FROM 'infinity'::timestamptz);
SELECT extract(timezone FROM '2024-07-01'::timestamp);
SELECT date_part('timezone', '2024-07-01'::date);
SELECT date_trunc('hour', '2024-11-03 05:30:00+00'::timestamptz), date_trunc('hour', '2024-11-03 06:30:00+00'::timestamptz),
  date_trunc('day', '2024-11-03 06:30:00+00'::timestamptz), date_trunc('month', '2024-11-30 06:30:00+00'::timestamptz);
SELECT date_trunc('hour', '1850-01-01 06:30:30+00'::timestamptz), date_trunc('year', '1850-01-01 03:30:30+00'::timestamptz);
SELECT date_trunc('day', '2024-07-01 02:00:00+00'::timestamptz, 'Asia/Tokyo'), date_trunc('day', '2024-07-01'::date, 'Asia/Tokyo');
SELECT date_trunc('day', now(), 'Mars');
-- BST has been the time of summer in London and, for three years, that of the winter too. So it stands for the whole
-- zone here. GMT has always been the same, and so it is that time in summer too.
SET TimeZone TO 'Europe/London';
SELECT date_trunc('day', '2024-01-15 12:00:00+00'::timestamptz, 'BST'), date_trunc('day', '2024-07-01 23:30:00+00'::timestamptz, 'bst'),
  date_trunc('day', '2024-07-01 23:30:00+00'::timestamptz, 'GMT'), '2024-01-15 12:00:00+00'::timestamptz AT TIME ZONE 'BST';
SET TimeZone TO 'America/St_Johns';
SELECT date_trunc('day', '2024-07-01 12:00:00+00'::timestamptz, 'NST'), date_trunc('day', '2024-07-01 12:00:00+00'::timestamptz, 'EST');
SET TimeZone TO 'America/New_York';

-- Each statement goes by the zone that holds when it runs, and what a transaction has set goes with it.
SELECT '2024-07-01 12:00:00+00'::timestamptz \; SET TimeZone TO 'Asia/Tokyo' \; SELECT '2024-07-01 12:00:00+00'::timestamptz;
BEGIN;
SET TimeZone TO 'Europe/Oslo';
SELECT '2024-07-01 12:00:00'::timestamptz;
ROLLBACK;
SELECT '2024-07-01 12:00:00'::timestamptz;
SELECT set_config('TimeZone', 'Europe/Oslo', false), '2024-07-01 12:00:00'::timestamptz, '2024-07-01 12:00:00'::timestamp::timestamptz;
PREPARE a AS SELECT '2024-07-01 12:00:00'::timestamptz, $1::timestamptz, '2024-07-01'::date::timestamptz, $2::text::timestamptz;
SET TimeZone TO 'America/New_York';
EXECUTE a ('2024-07-01 12:00:00', '2024-07-01 12:00:00');
DEALLOCATE a;

-- A literal in a definition stays the moment that it was, whatever zone a later session has.
CREATE TABLE visit (id integer, at timestamptz DEFAULT '2024-07-01 12:00:00', day timestamptz DEFAULT '2024-07-01'::date,
  born date DEFAULT '7/4/2024', CHECK (at > '2024-01-01' AND born > '1/2/2020'));
SET TimeZone TO 'Asia/Tokyo';
SET DateStyle TO 'ISO, DMY';
INSERT INTO visit VALUES (1);
INSERT INTO visit (id, at) VALUES (2, '2024-01-01 14:00:00');
INSERT INTO visit (id, at) VALUES (2, '2024-01-01 14:00:01');
INSERT INTO visit (id, born) VALUES (3, '2020-01-02');
ALTER TABLE visit ADD COLUMN gone timestamptz DEFAULT '2024-08-01 00:00:00', ADD CHECK (gone < '2/1/2025');
ALTER TABLE visit ALTER at SET DEFAULT '2/7/2024 09:00:00';
RESET DateStyle;
RESET TimeZone;
INSERT INTO visit VALUES (4);
SELECT * FROM visit ORDER BY id;
INSERT INTO visit (id, gone) VALUES (5, '2025-01-01 15:00:00');
CREATE UNIQUE INDEX visit_at ON visit (at);
SET TimeZone TO 'America/New_York';
INSERT INTO visit (id) VALUES (6);
SELECT id FROM visit WHERE at = '2024-07-01 20:00:00';
CREATE TABLE day (at date);
INSERT INTO day VALUES ('2024-07-01'), ('2024-01-01');
ALTER TABLE day ALTER at TYPE timestamptz;
SELECT * FROM day;
SET TimeZone TO 'Asia/Tokyo';
ALTER TABLE day ALTER at TYPE timestamp;
SELECT * FROM day;
RESET TimeZone;

-- What the session's own zone calls its time goes before what others mean by it.
SET TIME ZONE 3;
SHOW TimeZone;
SELECT '2024-01-01 00:00:00'::timestamp AT TIME ZONE '+03', '2024-01-01 00:00:00'::timestamp AT TIME ZONE '+3', '2024-01-01 00:00:00 +03'::timestamptz;
SET TimeZone TO 'UTC+5';
SELECT '2024-01-01 00:00:00'::timestamp AT TIME ZONE 'UTC', '2024-01-01 00:00:00 utc'::timestamptz, '2024-01-01 00:00:00Z'::timestamptz;
SET TimeZone TO 'EST+3';
SELECT '2024-01-01 00:00:00 EST'::timestamptz, '2024-01-01 00:00:00 PST'::timestamptz, '2024-01-01 00:00:00'::timestamp AT TIME ZONE 'est';
RESET TimeZone;
SET TIME ZONE INTERVAL '2' HOUR;
SELECT '2024-01-01 00:00:00'::timestamptz;
SET TIME ZONE INTERVAL '1:02:03';
SHOW TimeZone;
RESET TimeZone;

-- The final field sets the unit of a lone number, and drops smaller units.
SET TIME ZONE INTERVAL '2' HOUR TO MINUTE;
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '2:30' HOUR;
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '-1:02:03' HOUR TO MINUTE;
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '-2' MINUTE;
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '2';
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '5.5' HOUR;
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '1 minute';
SHOW TIME ZONE;
SET TIME ZONE INTERVAL '1 day';
SET TIME ZONE INTERVAL '1 month';
SET TIME ZONE INTERVAL '168:00';
SET TIME ZONE INTERVAL '2:70' HOUR;
SET TIME ZONE INTERVAL '2' DAY;
SET TIME ZONE INTERVAL '1:20' HOUR TO SECOND;
SHOW TIME ZONE;
RESET TIME ZONE;
