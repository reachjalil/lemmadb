-- INSERT: which column gets what, and what comes back.

CREATE TABLE book (
  id int PRIMARY KEY,
  title text NOT NULL,
  pages int DEFAULT 100,
  price double precision DEFAULT 9.5,
  note text
);

-- Without a list of columns the values go in from the left, and the rest get their defaults.
INSERT INTO book VALUES (1, 'Emma', 474, 12.25, 'a novel');
INSERT INTO book VALUES (2, 'Ulysses');
INSERT INTO book (title, id) VALUES ('Dune', 3);
INSERT INTO book (id, title, pages, price) VALUES (4, 'Kim', DEFAULT, NULL);
SELECT * FROM book ORDER BY id;

-- RETURNING gives the rows as they were stored.
INSERT INTO book (id, title) VALUES (5, 'She'), (6, 'It') RETURNING *;
INSERT INTO book (id, title) VALUES (7, 'We') RETURNING id * 10 AS tenfold, upper(title), note IS NULL;

-- Rows from a query. It reads the table as it was before, so this ends.
CREATE TABLE number (n int);
INSERT INTO number VALUES (1), (2), (3);
INSERT INTO number SELECT n + 10 FROM number;
SELECT * FROM number ORDER BY n;
INSERT INTO number SELECT g * g FROM generate_series(5, 7) AS g RETURNING n;
SELECT count(*), sum(n) FROM number;

-- Defaults only, and defaults for some.
CREATE TABLE preset (a int DEFAULT 7, b text DEFAULT 'x' || 'y', c boolean);
INSERT INTO preset DEFAULT VALUES;
INSERT INTO preset VALUES (DEFAULT, DEFAULT, true), (1, DEFAULT, false) RETURNING *;
SELECT * FROM preset ORDER BY a, c;

-- A value is converted if nothing can go wrong with it, or if it only loses its fraction.
CREATE TABLE cell (whole int, fraction double precision, word text);
INSERT INTO cell VALUES (2.5::double precision, 3, 'x'), ('7', '1.5', 5);
SELECT * FROM cell ORDER BY whole;
INSERT INTO cell (whole) VALUES (3e9::double precision);
INSERT INTO cell (whole) VALUES ('7'::text);
INSERT INTO cell (whole) VALUES (true);
INSERT INTO cell (whole) VALUES ('seven');

-- A literal in a query takes the type of the column that it goes into, unless DISTINCT or an order needs one before.
CREATE TABLE plan (n int, day date);
INSERT INTO plan SELECT 1, '2024-01-01' ORDER BY 1;
INSERT INTO plan SELECT DISTINCT 2, '2024-01-01'::date;
INSERT INTO plan SELECT DISTINCT 2, '2024-01-01';
INSERT INTO plan SELECT 2, '2024-01-01' ORDER BY 2;

SELECT * FROM plan;

-- One bad row, and none of the rows go in.
INSERT INTO number VALUES (100), (100 / 0), (101);
INSERT INTO book (id, title) VALUES (8, 'Nana'), (9, NULL);
INSERT INTO book (id, title) VALUES (8, 'Nana'), (1, 'Emma again');
INSERT INTO number SELECT 10 / (n - 3) FROM number;
INSERT INTO number VALUES (100) RETURNING 1 / (n - 100);
SELECT count(*) FROM number WHERE n >= 100;
SELECT count(*) FROM book WHERE id = 8;

-- Lists that don't match.
INSERT INTO number VALUES (1, 2);
INSERT INTO book (id, title) VALUES (8);
INSERT INTO book (id, id) VALUES (8, 8);
INSERT INTO book (id, author) VALUES (8, 'x');
INSERT INTO number VALUES (1), (2, 3);
INSERT INTO shelf VALUES (1);

-- The values of a query become those of the columns in the order of the table, and a serial counts there too.
CREATE TABLE label (id serial, name varchar(3), size smallint);
CREATE TABLE raw (name text, size int);
INSERT INTO raw VALUES ('long', 100000), ('b', 1);
INSERT INTO label (size, name) SELECT size, name FROM raw;
INSERT INTO label (size, name) SELECT size, 'a' FROM raw;
INSERT INTO label (size, name) SELECT size, name FROM raw WHERE size = 1 RETURNING *;
INSERT INTO label (size, name) VALUES (100000, 'long');
INSERT INTO label (size, name) VALUES (100000, 'long'), (1, 'a');

-- What is the same for each row is worked out before there is one. So a value that doesn't fit is the error, whatever
-- else is wrong with the rows, and a serial hasn't counted for it.
INSERT INTO label (size, name) VALUES (2, 'b') RETURNING *;
INSERT INTO label (size, name) VALUES (2, 'b'), (3, repeat('b', 4));
INSERT INTO label (size) VALUES (1 / 0);
INSERT INTO label (size, name) VALUES (2, 'c') RETURNING *;
INSERT INTO book (id, title) VALUES (1, 'There already'), (8, left('Nana', 1 / 0));
INSERT INTO book (id, title) VALUES (8, NULL), (8 / 0, 'Nana');
INSERT INTO book (id, title) VALUES (1, 'There already') ON CONFLICT (id) DO UPDATE SET id = 1 / 0;
INSERT INTO book (id, title) VALUES (8, 'Nana') ON CONFLICT (id) DO UPDATE SET id = 1 / 0;
CREATE TABLE broken (id serial, share int DEFAULT 1 / 0, size int);
INSERT INTO broken DEFAULT VALUES;
INSERT INTO broken (share) VALUES (DEFAULT), (1);
INSERT INTO broken (size) VALUES (1), (2);
INSERT INTO broken (size) SELECT size FROM raw;
INSERT INTO broken (share) VALUES (1) RETURNING *;
UPDATE label SET size = 100000 WHERE id = 1000;
UPDATE label SET size = 1 / 0 WHERE false;
-- But not what a row before can change.
INSERT INTO label (name) VALUES (set_config('application_name', 'x', false)), (current_setting('application_name'))
RETURNING name;
RESET application_name;
