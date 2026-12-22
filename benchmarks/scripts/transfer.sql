-- Everybody takes the lower id first, so that no two transfers wait for each other.
\set one random(1, :rows)
\set other random(1, :rows)
\set low least(:one, :other)
\set high greatest(:one, :other)
\set amount random(-100, 100)
BEGIN;
UPDATE account SET balance = balance - :amount WHERE id = :low;
UPDATE account SET balance = balance + :amount WHERE id = :high;
COMMIT;
