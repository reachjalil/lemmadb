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
