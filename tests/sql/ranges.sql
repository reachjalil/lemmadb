-- Discrete endpoints move to the next value, including across leap day.
SELECT '[1,4]'::int4range, '(1,5)'::int8range, '(,)'::int4range, '[2,2)'::int4range;
SELECT daterange('2024-02-28','2024-02-29','[]'), numrange(1.20,2.0,'(]');
SELECT '[2147483647,2147483647]'::int4range;
SELECT '[1,2'::int4range;
SELECT '[8,3]'::int4range;
SELECT int4range(1,3,'');
SELECT int4range(1,3,NULL);
SELECT lower(a), upper(a), lower_inc(a), upper_inc(a), lower_inf(a), upper_inf(a), isempty(a)
FROM (VALUES (int4range(NULL, -1, '[]')), ('empty'), ('[1,8)')) t(a);
SELECT int4range(4,9) @> 4, 9 <@ int4range(4,9), int4range(4,9) <@ '(,)', int4range(4,9) && '[9,10)';
SELECT int4range(4,9) -|- '[9,10)', int4range(4,9) * '[5,6)', int4range(4,9) + '(,4)', int4range(4,9) - '[7,)';
SELECT int4range(1,3) + int4range(6,8);
SELECT int4range(1,8) - int4range(2,4);
SELECT numrange(1,3) - numrange(2,4,'()'), numrange(1.00,3.0) = numrange(1,3);
SELECT '{[4,6), empty, [1,3), [3,4), (9,)}'::int4multirange;
CREATE TABLE spans (r int4range PRIMARY KEY);
INSERT INTO spans VALUES ('[1,3)'), ('empty'), ('(,-1]'), ('[-4,10)'), ('[1,)');
SELECT r FROM spans ORDER BY r;
INSERT INTO spans VALUES ('(0,2]');
DROP TABLE spans;
