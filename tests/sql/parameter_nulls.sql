-- Parameter substitution must not turn a whole expression into NULL just because one argument is NULL.
PREPARE choose(numeric, numeric, real) AS SELECT CASE $1 WHEN $2 THEN $3 ELSE 0::real END;
EXECUTE choose(NULL, 'NaN', 0.1);
EXECUTE choose('NaN', 'NaN', 0.1);
EXECUTE choose(1, 1, NULL);
PREPARE fallback(int, int) AS SELECT coalesce($1, $2), greatest($1, $2), least($1, $2),
  $1 IN (1, $2), $1 = 1 OR $2 = 1, $1 = 1 AND $2 = 1, concat($1, $2);
EXECUTE fallback(1, NULL);
EXECUTE fallback(NULL, 2);
EXECUTE fallback(NULL, NULL);
EXECUTE fallback(1, 2);
