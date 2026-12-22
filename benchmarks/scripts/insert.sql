\set account random(1, :rows)
INSERT INTO event (account, note) VALUES (:account, 'a short note');
