\set id random(1, :rows)
SELECT owner, balance FROM account WHERE id = :id;
