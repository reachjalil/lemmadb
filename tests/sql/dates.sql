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

-- The clock stands still inside a transaction.
BEGIN;
SELECT now() = now(), now() > '2024-01-01', now() IS NOT DISTINCT FROM current_timestamp;
COMMIT;
