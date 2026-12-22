-- Where LemmaDB answers unlike PostgreSQL on purpose. The two .out files beside this one show what each says.

-- There is no numeric. A literal with a point is a double, so it is only as exact as one.
SELECT 0.1 + 0.2;
SELECT 1.10;
SELECT 1::numeric;

-- So a sum or an average that PostgreSQL gives as numeric has another type here. The sum of bigints is a bigint,
-- which can overflow, and the average of integers is a double.
CREATE TABLE much (small int, large bigint);
INSERT INTO much VALUES (1, 9223372036854775807), (2, 1);
SELECT sum(large) FROM much;
SELECT avg(small) FROM much;

-- SERIALIZABLE is refused. The engine lets two transactions each read what the other one writes, so it can't
-- keep that promise. PostgreSQL would.
BEGIN ISOLATION LEVEL SERIALIZABLE;
ROLLBACK;
