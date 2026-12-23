-- Joins, aliases, and which column a name means.

CREATE TABLE author (id int PRIMARY KEY, name text);
CREATE TABLE book (id int PRIMARY KEY, author int, title text, year int);
INSERT INTO author VALUES (1, 'Austen'), (2, 'Borges'), (3, 'Calvino'), (4, NULL);
INSERT INTO book VALUES (10, 1, 'Emma', 1815), (11, 1, 'Persuasion', 1817), (12, 2, 'Ficciones', 1944),
  (13, NULL, 'Beowulf', NULL), (14, 9, 'Lost', 1999);

-- An inner join gives the pairs that match. NULL matches nothing.
SELECT a.name, b.title FROM author a JOIN book b ON b.author = a.id ORDER BY b.id;
SELECT a.name, b.title FROM author a, book b WHERE b.author = a.id AND b.year > 1816 ORDER BY b.id;

-- A left join also gives each left row that has no match, with NULLs beside it.
SELECT a.id, a.name, b.title FROM author a LEFT JOIN book b ON b.author = a.id ORDER BY a.id, b.id;
SELECT b.title, a.name FROM book b LEFT OUTER JOIN author a ON a.id = b.author ORDER BY b.id;

-- A condition in ON takes matches away. The same one in WHERE takes rows away.
SELECT a.id, b.title FROM author a LEFT JOIN book b ON b.author = a.id AND b.year > 1900 ORDER BY a.id, b.id;
SELECT a.id, b.title FROM author a LEFT JOIN book b ON b.author = a.id WHERE b.year > 1900 ORDER BY a.id, b.id;
SELECT a.id FROM author a LEFT JOIN book b ON b.author = a.id WHERE b.id IS NULL ORDER BY a.id;

-- Each with each.
SELECT count(*) FROM author CROSS JOIN book;
SELECT count(*) FROM author a, author b, author c;
SELECT a.id, b.id FROM author a CROSS JOIN author b WHERE a.id < b.id AND b.id < 4 ORDER BY a.id, b.id;

-- A table with itself, and conditions other than equality.
SELECT early.title, late.title FROM book early JOIN book late ON early.author = late.author AND early.year < late.year;
SELECT x.id, y.id FROM book x JOIN book y ON x.year + 2 >= y.year AND x.year < y.year;

-- Several equations between two tables, all of which have to hold.
CREATE TABLE seat (hall text, line int, place smallint, price int);
CREATE TABLE ticket (hall text, line bigint, place int, who text);
CREATE INDEX ON ticket (hall, line);
INSERT INTO seat VALUES ('A', 1, 1, 10), ('A', 1, 2, 10), ('A', 2, 1, 8), ('B', 1, 1, 7), (NULL, 1, 1, 1), ('B', NULL, 2, 5);
INSERT INTO ticket VALUES ('A', 1, 2, 'Ann'), ('A', 2, 1, 'Bob'), ('A', 2, 2, 'Cid'), ('B', 1, 1, 'Dan'), ('B', 1, 1, 'Eve'),
  (NULL, 1, 1, 'Fay'), ('B', NULL, 2, 'Gus');
SELECT who, price FROM seat s JOIN ticket t ON s.hall = t.hall AND t.line = s.line AND s.place = t.place ORDER BY who;
SELECT who, price FROM ticket t JOIN seat s ON s.hall = t.hall AND t.line = s.line AND s.place = t.place ORDER BY who;
SELECT who, price FROM ticket t LEFT JOIN seat s ON s.hall = t.hall AND t.line + 1 = s.line * 2 AND price > 7 ORDER BY who, price;
SELECT s.hall, s.line, who FROM seat s LEFT JOIN ticket t ON s.hall = t.hall AND t.line = s.line AND s.hall = 'B' AND who < 'E'
  ORDER BY s.hall, s.line, s.place;
SELECT count(*) FROM seat s, ticket t WHERE s.hall = t.hall AND t.line = s.line AND s.price::float8 = t.place + 6::float8;

-- Three tables, from left to right.
CREATE TABLE prize (book int, prize text);
INSERT INTO prize VALUES (12, 'Formentor'), (12, 'Second'), (10, 'None');
SELECT a.name, b.title, p.prize
  FROM author a LEFT JOIN book b ON b.author = a.id LEFT JOIN prize p ON p.book = b.id
  ORDER BY a.id, b.id, p.prize;
SELECT a.name, p.prize
  FROM author a LEFT JOIN book b ON b.author = a.id JOIN prize p ON p.book = b.id
  ORDER BY p.prize;

-- JOIN binds more tightly than a comma. So the condition of a JOIN doesn't see what stands before a comma.
SELECT count(*) FROM author, book b JOIN prize ON prize.book = id;
SELECT author.id, b.id, prize FROM author, book b LEFT JOIN prize ON prize.book = b.id AND id > 10
  WHERE b.author = author.id ORDER BY 1, 2, 3;
SELECT author.name FROM author, book JOIN prize ON prize.book = author.id;
SELECT author.name FROM author, book JOIN prize ON prize = name;
SELECT a.name FROM author a, book JOIN prize ON prize.book = author.id;
SELECT a.name, prize FROM author a CROSS JOIN book b JOIN prize ON prize.book = b.id AND b.author = a.id ORDER BY prize;

-- Stars.
SELECT * FROM author a JOIN prize p ON p.book = a.id + 9;
SELECT p.*, a.name FROM author a JOIN prize p ON p.book = a.id + 9;
SELECT author.id FROM author ORDER BY author.id LIMIT 1;
SELECT count(*) FROM author *;
SELECT count(*) FROM author * AS a, book * b WHERE b.author = a.id;

-- If there is nothing to join, nobody asks for the other side. So these are no errors.
SELECT a.id, b.x FROM author a, (SELECT 1 / (year - 1815) AS x FROM book) b WHERE a.id < 0;
SELECT a.id, b.x FROM author a LEFT JOIN (SELECT 1 / (year - 1815) AS x FROM book) b ON true WHERE a.id < 0;

-- A function in FROM.
SELECT * FROM generate_series(1, 3);
SELECT n, a.name FROM generate_series(1, 5) AS n LEFT JOIN author a ON a.id = n ORDER BY n;
SELECT * FROM generate_series(6, 1, -2) AS n;
SELECT count(*) FROM generate_series(3, 1) AS n;
SELECT * FROM generate_series(1, 5, 0);

-- Names that are unclear or unknown.
SELECT id FROM author a JOIN book b ON b.author = a.id;
SELECT c.id FROM author a;
SELECT author.id FROM author a;
SELECT 1 FROM author, author;
SELECT 1 FROM author a JOIN book a ON true;
SELECT 1 FROM author a JOIN book b ON a.id;
SELECT x.* FROM author a;
SELECT *;
