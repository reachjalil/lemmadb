CREATE TABLE samples(id int PRIMARY KEY, site text, moment int, v int, bits bit(4));
INSERT INTO samples VALUES
 (1,'a',1,NULL,NULL),(2,'a',1,5,B'0110'),(3,'a',2,1,B'1001'),
 (4,'a',4,2,B'1101'),(5,'a',4,3,B'1010'),(6,'a',5,-1,B'1111'),
 (7,'a',NULL,2,NULL),(8,'b',1,0,B'0000'),(9,'b',2,NULL,NULL),(10,'c',1,NULL,NULL);
SELECT id, every(v>0) OVER w, bit_and(v::int2) OVER w, bit_or(v) OVER w, bit_xor(v::int8) OVER w,
       bit_and(bits) OVER w, bit_or(bits) OVER w, bit_xor(bits) OVER w
FROM samples WINDOW w AS (PARTITION BY site ORDER BY moment) ORDER BY id;
SELECT id, bit_and(v) FILTER (WHERE v>0) OVER w, bit_xor(v) FILTER (WHERE v IS NOT NULL) OVER w,
       every(v=2) FILTER (WHERE site='a') OVER w, bit_or(bits) OVER w
FROM samples WINDOW w AS (PARTITION BY site ORDER BY moment GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE GROUP)
ORDER BY id;
SELECT id, bit_or(bits) OVER (w ROWS BETWEEN 2 PRECEDING AND 1 FOLLOWING EXCLUDE CURRENT ROW),
       bit_and(v) OVER (w ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING),
       bit_xor(v) OVER (w ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING),
       every(v>=0) OVER (w ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING)
FROM samples WINDOW w AS (PARTITION BY site ORDER BY id) ORDER BY id;
SELECT id, bit_and(bits) OVER w, bit_or(v) OVER w, bit_xor(v) OVER w, every(v>1) OVER w
FROM samples WINDOW w AS (PARTITION BY site ORDER BY moment DESC NULLS LAST RANGE 1 PRECEDING EXCLUDE TIES)
ORDER BY id;
SELECT id, variance(v) OVER w, var_samp(v) OVER w, var_pop(v) OVER w,
       stddev(v) OVER w, stddev_samp(v) OVER w, stddev_pop(v) OVER w
FROM samples WINDOW w AS (PARTITION BY site ORDER BY moment) ORDER BY id;
SELECT id, variance(v::int8) FILTER (WHERE v>0) OVER w,
       var_samp(v::numeric(8,2)) OVER w, stddev_pop(v::int2) OVER w
FROM samples WINDOW w AS (PARTITION BY site ORDER BY moment GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE CURRENT ROW)
ORDER BY id;
SELECT id, var_pop(v::float8) OVER w, var_samp(v::real) OVER w, stddev_pop(v::float8) OVER w,
       stddev(v::real) OVER w, every(v IS NOT NULL) OVER w
FROM samples WINDOW w AS (PARTITION BY site ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 FOLLOWING) ORDER BY id;
SELECT id, var_pop(v) OVER w, stddev_samp(v) OVER w, bit_xor(v) OVER w
FROM samples WINDOW w AS (PARTITION BY site ORDER BY moment RANGE BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING EXCLUDE TIES)
ORDER BY id;
SELECT site, var_pop(sum(v)) OVER (ORDER BY site), every(count(*)>1) OVER (),
       bit_or(max(v)) OVER (ORDER BY site) FROM samples GROUP BY site ORDER BY site;
SELECT id, var_pop(12/v) FILTER (WHERE v<>0) OVER w, bit_and(12/v) FILTER (WHERE v<>0) OVER w
FROM samples WINDOW w AS (ORDER BY id) ORDER BY id;
SELECT pg_typeof(bit_xor(1::smallint) OVER ()),pg_typeof(bit_or(1::bigint) OVER ()),
       pg_typeof(bit_and(B'1') OVER ()),pg_typeof(every(true) OVER ()),
       pg_typeof(variance(1) OVER ()),pg_typeof(stddev(1::real) OVER ());
SELECT i, var_pop(v) OVER w, var_samp(v) OVER w, stddev_pop(v) OVER w
FROM (VALUES(1,1.10::numeric),(2,2.2),(3,3.300),(4,'NaN'),(5,'Infinity')) q(i,v)
WINDOW w AS (ORDER BY i) ORDER BY i;
SELECT i, var_pop(v) OVER w, var_samp(v) OVER w, stddev_samp(v) OVER w
FROM (VALUES (1,'Infinity'::float8),(2,1),(3,'-Infinity'),(4,'NaN')) q(i,v)
WINDOW w AS (ORDER BY i) ORDER BY i;
SELECT bit_and(v) OVER () FROM (VALUES (B'11'),(B'00' || B'1')) s(v);
SELECT bit_or('x'::text) OVER ();
SELECT every(1) OVER ();
SELECT stddev('x'::text) OVER ();
SELECT variance(DISTINCT v) OVER () FROM samples;
SELECT bit_xor(v ORDER BY id) OVER () FROM samples;
SELECT var_pop(v) IGNORE NULLS OVER () FROM samples;
SELECT variance(v) OVER () FROM (VALUES(1e300::float8),(2e300::float8)) s(v);
DROP TABLE samples;
