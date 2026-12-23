-- Dates and times. The time zone is UTC.

CREATE TABLE trip (id int PRIMARY KEY, day date, leaves timestamp, lands timestamptz);
INSERT INTO trip VALUES
  (1, '2024-02-29', '2024-02-29 08:30:00', '2024-02-29 08:30:00+00'),
  (2, '1999-12-31', '1999-12-31 23:59:59.999999', '1999-12-31T23:59:59.5+02:00'),
  (3, '0001-01-01', '0001-01-01 00:00:00', '2024-07-01 12:00:00 -05:30'),
  (4, NULL, NULL, NULL);
SELECT * FROM trip ORDER BY id;
SELECT id FROM trip ORDER BY lands, id;
SELECT id FROM trip WHERE day < '2000-01-01' ORDER BY id;
SELECT min(day), max(leaves), count(lands) FROM trip;

-- Six digits of a second are kept, and those after them are rounded.
SELECT '2024-01-01 00:00:00.1234567'::timestamp, '2024-01-01 00:00:00.100'::timestamp;
SELECT '2023-12-31 23:59:59.9999999'::timestamp;
SELECT '2024-01-01'::timestamp, '2024-01-01 10:20'::timestamp, '2024-01-01 24:00:00'::timestamp;

-- A timestamp without a zone leaves out the one it is given, and one with a zone moves it to UTC.
SELECT '2024-01-01 12:00:00+05'::timestamp, '2024-01-01 12:00:00+05'::timestamptz, '2024-01-01 12:00:00Z'::timestamptz;

-- Leap years, and days that never were.
SELECT '2000-02-29'::date, '2024-02-29'::date;
SELECT '1900-02-29'::date;
SELECT '2024-02-30'::date;
SELECT '2024-01-01 25:00:00'::timestamp;

-- Days are counted, so whole numbers can be added and two dates subtracted.
SELECT '2024-02-28'::date + 2, '2024-03-01'::date - 1, '2024-03-01'::date - '2023-03-01'::date;
SELECT 7 + '2024-12-31'::date;

-- From one to the other.
SELECT '2024-05-06 23:59:59'::timestamp::date, '2024-05-06'::date::timestamp, '2024-05-06 07:08:09'::timestamptz::timestamp;
SELECT '2024-05-06'::date = '2024-05-06 00:00:00'::timestamp, '2024-05-06'::date < '2024-05-06 00:00:01'::timestamptz;
SELECT 'on ' || '2024-05-06'::date, '2024-05-06 07:08:09'::timestamp::text;

-- A date can be later than each timestamp. Then it has none, and in a comparison it still comes behind them.
SELECT '300000-01-01'::date::timestamp;
SELECT '300000-01-01'::date > '294276-12-31 23:59:59'::timestamp, '300000-01-01'::date < 'infinity'::timestamptz;
SELECT 'infinity'::date = 'infinity'::timestamp, '-infinity'::date < '-infinity'::timestamp;
CREATE TABLE due (day date, moment timestamptz);
INSERT INTO due VALUES ('2024-01-01', '2024-01-01'), ('300000-01-01', '294276-12-31'), ('5874897-12-31', 'infinity');
SELECT day FROM due WHERE day < now();
SELECT day FROM due WHERE day > moment OR day = moment ORDER BY day;
SELECT day FROM due WHERE day BETWEEN '294276-12-31'::timestamp AND 'infinity'::timestamptz ORDER BY day;
SELECT d.day, e.day FROM due d JOIN due e ON d.day = e.moment;
INSERT INTO due (moment) SELECT day FROM due;

-- The sum of a date and a number has to be a day of the calendar.
SELECT '5874897-12-30'::date + 1, '4714-11-25 BC'::date - 1, 'infinity'::date + 1;
SELECT '5874897-12-31'::date + 1;
SELECT '5874897-12-31'::date + 2451699;
SELECT '4714-11-24 BC'::date - 1;

-- The parts of a day and of a moment. Weeks begin on Monday, and the first one of a year has its first Thursday.
SELECT extract(year FROM day), extract(quarter FROM day), extract(month FROM day), extract(day FROM day),
    extract(week FROM day), extract(isoyear FROM day), extract(dow FROM day), extract(isodow FROM day),
    extract(doy FROM day) FROM trip ORDER BY id;
SELECT date_part('hour', leaves), date_part('minute', leaves), date_part('second', leaves),
    date_part('milliseconds', leaves), date_part('microseconds', leaves), date_part('epoch', leaves) FROM trip ORDER BY id;
SELECT day, date_part('week', day), date_part('ISOYEAR', day), extract('doy' FROM day) FROM (
    SELECT '2027-01-03'::date + n AS day FROM generate_series(-370, 370, 74) AS n) AS some ORDER BY day;
SELECT extract(year FROM '0001-12-31 BC'::date), date_part('isoyear', '0001-01-01 BC'::date), date_part('epoch', '1970-01-02'::date);
SELECT extract(second FROM leaves), extract(milliseconds FROM leaves), extract(microseconds FROM leaves),
    extract(epoch FROM leaves), extract(epoch FROM lands), extract(epoch FROM day) FROM trip ORDER BY id;
SELECT extract(epoch FROM '1969-12-31 23:59:59.75'::timestamp), extract(epoch FROM '4714-11-24 BC'::date), extract(epoch FROM now()) > 1.7e9;
SELECT extract(epoch FROM '294276-12-31 23:59:59.999999'::timestamp), extract(epoch FROM '294247-01-10 04:00:54.775808+00'::timestamptz),
    extract(epoch FROM '4714-11-24 BC'::timestamp), date_part('epoch', '294276-12-31 23:59:59.999999'::timestamp);
SELECT extract(hour FROM day) FROM trip;
SELECT extract(second FROM day) FROM trip;
SELECT pg_typeof(extract(year FROM now())), pg_typeof(date_part('year', now())), extract(year FROM now()) >= 2024;
SELECT extract(year FROM day)::int AS year, count(*) FROM trip GROUP BY extract(year FROM day) ORDER BY year;
SELECT id FROM trip WHERE extract(month FROM day) = 2 OR extract(year FROM day) BETWEEN 1 AND 1999 ORDER BY id;

-- When the year, the week, the minute and so on began.
SELECT date_trunc('year', leaves), date_trunc('quarter', leaves), date_trunc('month', leaves), date_trunc('week', leaves)
    FROM trip ORDER BY id;
SELECT date_trunc('day', lands), date_trunc('hour', lands), date_trunc('minute', lands), date_trunc('second', lands)
    FROM trip ORDER BY id;
SELECT date_trunc('milliseconds', '2024-01-01 10:20:30.123456'::timestamp), date_trunc('microseconds', '2024-01-01'::timestamp);
SELECT date_trunc('month', day), pg_typeof(date_trunc('month', day)), pg_typeof(date_trunc('month', leaves)) FROM trip WHERE id = 1;
SELECT date_trunc('month', lands) AS month, count(*) FROM trip GROUP BY month ORDER BY month;
SELECT date_trunc('year', '4714-12-01 BC'::timestamp);
SELECT date_trunc('dow', now());
SELECT date_trunc('day', '2024-01-01');

-- Of infinity, only what grows with the time is known.
SELECT date_part('year', 'infinity'::date), date_part('month', 'infinity'::timestamp), date_part('epoch', '-infinity'::timestamptz),
    extract(day FROM 'infinity'::date), date_trunc('day', '-infinity'::timestamp), extract(year FROM 'infinity'::date),
    extract(epoch FROM '-infinity'::timestamp), extract(isoyear FROM '-infinity'::date), extract(second FROM 'infinity'::timestamp);

-- The clock stands still inside a transaction.
BEGIN;
SELECT now() = now(), now() > '2024-01-01', now() IS NOT DISTINCT FROM current_timestamp;
COMMIT;

-- Month names, a twelve-hour clock and fixed offsets.
SELECT 'Jan 8 1999'::date, 'January 8, 1999'::date, 'Feb 29 2000'::timestamp;
SELECT 'Oct 31 2024 04:05 PM'::timestamp, '2024-02-29 04:05 PM'::timestamp;
SELECT '2024-01-01 12:00 am'::timestamp, '2024-01-01 12:00 PM'::timestamp;
SELECT '2024-01-01 13:00 PM'::timestamp;
SELECT '2000-01-01 00:00:00 UTC'::timestamptz, '2000-01-01 00:00:00 PST'::timestamptz;
SELECT '2000-07-01 4:30 pm PDT'::timestamptz, '2000-07-01 4:30 pm PST'::timestamptz;
SELECT '2024-01-01 11:30 PM +02'::timestamptz, '2024-01-01 10:30 UTC'::timestamp;
SELECT 'Feb 29 1900'::date;

-- The order at PREPARE fixes literals. A cast of a text column uses the current order.
SET DateStyle TO 'ISO, MDY';
SELECT '01/02/03'::date, '01/02/03'::timestamp, '12/31/69'::date, '12/31/70'::date;
PREPARE dated(text) AS SELECT '01/02/03'::date, $1::date;
SET DateStyle TO 'ISO, DMY';
SELECT '01/02/03'::date, '31/12/2024 16:30'::timestamp;
EXECUTE dated('01/02/03');
SET DateStyle TO 'ISO, YMD';
SELECT '01/02/03'::date, '2024/02/29'::date;
EXECUTE dated('01/02/03');
DEALLOCATE dated;
RESET DateStyle;

-- Changing the output format alone preserves the field order.
SET DateStyle TO 'ISO, DMY';
SET DateStyle TO ISO;
SHOW DateStyle;
SELECT '01/02/03'::date;
SET DateStyle TO MDY;
SHOW DateStyle;
SELECT '01/02/03'::date;
RESET DateStyle;
