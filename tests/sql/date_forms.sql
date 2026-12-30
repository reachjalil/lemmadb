-- Dates and times in the forms that people and programs write them in.

SET timezone = 'America/New_York';
SELECT '20261223'::date, '23 Dec 2026'::date, 'December 23, 2026'::date, '2026-Dec-23'::date, '2026.12.23'::date;
SELECT '20260110T120000Z'::timestamptz, '2026-01-10 12:00-0800'::timestamptz, '2026-12-23Z'::timestamptz,
    'Wed, 23 Dec 2026 10:00:00 GMT'::timestamptz, 'Wed Dec 23 10:00:00 2026'::timestamp;
SELECT '12/23/2026, 9:30:00 PM'::timestamp, '2026-12-23 at 09:30'::timestamp, '2026-357'::date, 'J2451545'::date;

-- The order of short dates is that of DateStyle. A year with four digits in front, and the name of a month, are clear.
SELECT '01/02/03'::date, '1 2 2003'::date, '1.2.2003'::date, '2003-01-02'::date, '8 Jan 99'::date;
SET datestyle = 'ISO, DMY';
SELECT '01/02/03'::date, '1 2 2003'::date, '1.2.2003'::date, '2003-01-02'::date, '8 Jan 99'::date;
SET datestyle = 'ISO, YMD';
SELECT '01/02/03'::date, '2003/01/02'::date, '2003-01-02'::date, '99 Jan 8'::date, '8 Jan 1999'::date;
SELECT '1.2.2003'::date;
RESET datestyle;

-- Words that go by the clock: the day begins at midnight in the session's zone, and now is when the transaction began.
BEGIN;
SELECT 'now'::timestamptz = now(), 'now()'::timestamptz = now(), 'NOW'::timestamp = localtimestamp, 'now'::date = current_date,
    'now'::timestamptz(0) = now()::timestamptz(0);
SELECT 'today'::date = current_date, ' Today '::timestamp = date_trunc('day', localtimestamp), 'today'::timestamptz = date_trunc('day', now()),
    'tomorrow'::date - 'yesterday'::date, 'tomorrow 10:30'::timestamp - current_date, '10:30 today'::timestamp = current_date + interval '10:30',
    'today 10:30Z'::timestamptz = (current_date + interval '10:30') AT TIME ZONE 'UTC';
SELECT '{today,2026-12-23,"23 Dec 2026"}'::date[] = ARRAY[current_date, '2026-12-23', '2026-12-23'];
COMMIT;
SELECT text::date = current_date FROM (VALUES ('today'), ('now')) AS words (text);
PREPARE since (timestamptz) AS SELECT $1 <= now() AND $1 > now() - interval '1 hour';
EXECUTE since ('now');
EXECUTE since ('yesterday');

-- In a definition they are worked out at once, so each row gets the day on which the table was made.
CREATE TABLE note (id int, day date DEFAULT 'today', added timestamptz DEFAULT 'now', CHECK (added >= 'yesterday'));
INSERT INTO note (id) VALUES (1), (2);
SELECT id, day - current_date BETWEEN -1 AND 0 AS today, added < now() AS before, added > now() - interval '1 hour' AS lately FROM note ORDER BY id;
SELECT count(DISTINCT added) FROM note;
-- Keep tomorrow's distance from today in the failing row so its error reads the same every day.
INSERT INTO note VALUES (3, date '2026-12-23' + ('tomorrow'::date - current_date), '1999-01-08');
DROP TABLE note;

-- What no date can be
SELECT 'today now'::date;
SELECT 'today 2026-12-23'::date;
SELECT '23/12/2026'::date;
SELECT 'soon'::date;
SELECT 'tod'::date;
SELECT 'Janu 8 1999'::date;
SELECT '2026-12-23T'::timestamp;
SELECT '2026-12-23T10'::timestamp;
SELECT '20260229'::date;
SELECT '10:00 2026-12-23'::timestamp;
SELECT '+010000-01-01T00:00:00Z'::timestamptz;
SELECT 'Wed Dec 23 2026 10:00:00 GMT+0100 (CET)'::timestamptz;

-- PostgreSQL skips the character after a month name inside a delimited date.
SELECT '2024-Feb29'::date, '2024-Feb-29'::date, '2024--02-29'::date, '2024/Feb11'::date, '2024-02--29'::date;
SELECT '2024-Feb2'::date;
SELECT '- infinity'::date, '+ infinity'::timestamp, '-   Infinity'::timestamptz;
SELECT '2026.12.23 10:00'::time, '2026-12-23 10:00 BC'::time, '10:00:00 UTC+2'::time, ':3:5'::time;
SELECT '10:00:00 America/New_York'::time;
SELECT '10:00 Etc/UTC'::time, '10:00 Etc/GMT+3'::time, '10:00 UTC+02:10'::time;
SELECT '10:00 EST5EDT'::time;
SELECT '10:00 Japan'::time;
SELECT '10:00 America/Unknown'::time;
-- Seasonal rules also work as POSIX names without a matching time zone file.
SELECT '10:00 ABC5XYZ'::time;
SELECT '10:00 ABC5XYZ4'::time;
SELECT '10:00 ABC5XYZ5'::time, '10:00 ABC5:30XYZ5:30'::time;
SELECT '10:00 ABC5XYZ4z'::time;
SELECT '10:00 ABC5XYZ+168'::time;
