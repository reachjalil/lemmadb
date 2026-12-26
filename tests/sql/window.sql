CREATE TABLE scores (id int, team text, points int);
INSERT INTO scores VALUES (1,'b',5),(2,'a',10),(3,'a',5),(4,'a',10),(5,'a',NULL),(6,NULL,2),(7,'a',2);
SELECT row_number() OVER (), rank() OVER (), dense_rank() OVER ();
SELECT id, row_number() OVER (PARTITION BY team ORDER BY points DESC NULLS LAST, id),
       rank() OVER (PARTITION BY team ORDER BY points DESC NULLS LAST),
       dense_rank() OVER (PARTITION BY team ORDER BY points DESC NULLS LAST)
  FROM scores ORDER BY id;
SELECT id, rank() OVER (ORDER BY points ASC NULLS FIRST) * 2 AS twice
  FROM scores WHERE id > 1 ORDER BY twice, id LIMIT 3 OFFSET 1;
SELECT team, sum(points), row_number() OVER (ORDER BY sum(points) DESC)
  FROM scores GROUP BY team HAVING sum(points) > 2 ORDER BY team;
SELECT DISTINCT rank() OVER (ORDER BY points) FROM scores ORDER BY 1;
SELECT id FROM scores ORDER BY row_number() OVER (ORDER BY id DESC) LIMIT 2;
SELECT * FROM (SELECT id, row_number() OVER (ORDER BY id) AS n FROM scores) s WHERE id = 4;
SELECT id FROM scores WHERE row_number() OVER () = 1;
SELECT id FROM scores GROUP BY id, rank() OVER ();
SELECT team FROM scores GROUP BY team HAVING dense_rank() OVER () > 1;
SELECT rank() OVER (ORDER BY row_number() OVER ()) FROM scores;
SELECT sum(rank() OVER ()) FROM scores;
SELECT row_number() OVER () AS n FROM scores GROUP BY 1;
SELECT row_number();
SELECT abs(id) OVER () FROM scores;
SELECT row_number() FILTER (WHERE true) OVER ();
SELECT team, rank() OVER (ORDER BY points) FROM scores GROUP BY team;
BEGIN;
SELECT row_number() OVER (ORDER BY id) + 1 FROM scores ORDER BY 1 LIMIT 2;
SELECT 1 WHERE rank() OVER () = 1;
ROLLBACK;
SELECT rank() OVER (ORDER BY id) FROM scores FOR UPDATE;

SELECT id, lag(points) OVER (PARTITION BY team ORDER BY id),
       lead(points, 2, -id) OVER (PARTITION BY team ORDER BY id),
       lag(id, -1) OVER (ORDER BY id), lead(id, 0) OVER (ORDER BY id)
  FROM scores ORDER BY id;
SELECT id, first_value(points) OVER (ORDER BY id), last_value(team) OVER (ORDER BY id),
       nth_value(points, 3) OVER (ORDER BY id), ntile(3) OVER (ORDER BY id),
       ntile(9) OVER (PARTITION BY team ORDER BY id) FROM scores ORDER BY id;
SELECT id, nth_value(points, 2) OVER (ORDER BY points), last_value(points) OVER (ORDER BY points)
  FROM scores ORDER BY id;
SELECT team, lag(sum(points), 1, 0) OVER (ORDER BY team) FROM scores GROUP BY team ORDER BY team;
SELECT lag(1, NULL, 99) OVER (), lead(1,1,2.5) OVER (), ntile(NULL) OVER (), nth_value(1,NULL) OVER ();
SELECT lag('x',1,'default') OVER (), first_value('x'::text) OVER (), lead(id,0,1/(id-id)) OVER (ORDER BY id) FROM scores ORDER BY id;
SELECT ntile(0) OVER ();
SELECT nth_value(1,0) OVER ();
SELECT lag(row_number() OVER ()) OVER ();
SELECT lag(1, 2::bigint) OVER ();
SELECT lag(1, 1, 'x'::text) OVER ();
SELECT first_value('x') OVER ();
SELECT first_value(generate_series(1,2)) OVER ();
BEGIN;
SELECT lead(id, 1, -1) OVER (ORDER BY id) FROM scores ORDER BY id LIMIT 2;
SELECT ntile(-1) OVER ();
ROLLBACK;

SELECT id, count(*) OVER (), count(points) OVER (PARTITION BY team),
       sum(points) OVER (ORDER BY points), avg(points) OVER (PARTITION BY team ORDER BY id),
       min(points) OVER (PARTITION BY team), max(points) OVER (ORDER BY id DESC)
  FROM scores ORDER BY id;
SELECT id, bool_and(points > 2) OVER (PARTITION BY team ORDER BY id),
       bool_or(points = 10) OVER (ORDER BY points DESC),
       string_agg(team, '/') FILTER (WHERE id <> 3) OVER (ORDER BY id),
       array_agg(points) FILTER (WHERE id > 2) OVER (ORDER BY id)
  FROM scores ORDER BY id;
SELECT id, count(*) FILTER (WHERE points > 8) OVER (ORDER BY id),
       sum(10 / (id - 3)) FILTER (WHERE id <> 3) OVER (ORDER BY id),
       sum(points) FILTER (WHERE false) OVER (), avg(points) OVER (ORDER BY points)
  FROM scores ORDER BY id;
SELECT team, sum(sum(points)) OVER (ORDER BY team), count(*) OVER ()
  FROM scores GROUP BY team HAVING sum(points) > 2 ORDER BY team;
SELECT id, sum(points) OVER () FROM scores LIMIT 1;
SELECT count(DISTINCT points) OVER () FROM scores;
SELECT array_agg(id ORDER BY points) OVER () FROM scores;
SELECT sum(row_number() OVER ()) OVER ();
SELECT sum(1) FILTER (WHERE rank() OVER () = 1) OVER ();
SELECT sum(1) FILTER (WHERE count(*) > 1) OVER ();
BEGIN;
SELECT count(*) OVER (), sum(id) OVER () FROM scores WHERE id = 1;
ROLLBACK;
SELECT id, sum(points::numeric) OVER (ORDER BY id), avg(points::float8) OVER (ORDER BY id),
       max(team) OVER (ORDER BY id), min(points) OVER (ORDER BY id DESC),
       count(*) FILTER (WHERE team IS NULL) OVER (PARTITION BY team)
  FROM scores ORDER BY id;
SELECT id, array_agg(points) FILTER (WHERE false) OVER (), sum(points) OVER (PARTITION BY team)
  FROM scores WHERE id > 100;
