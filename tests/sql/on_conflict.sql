-- INSERT .. ON CONFLICT: what happens to a row whose key is taken.

CREATE TABLE stock (sku text PRIMARY KEY, amount int NOT NULL DEFAULT 0, shelf int UNIQUE, CHECK (amount >= 0));
INSERT INTO stock VALUES ('nut', 10, 1), ('bolt', 20, 2);

-- DO NOTHING leaves the row out, and RETURNING gives only the rows that went in.
INSERT INTO stock VALUES ('nut', 99, 9), ('gear', 30, 3) ON CONFLICT DO NOTHING RETURNING sku;
INSERT INTO stock VALUES ('cog', 5, 1) ON CONFLICT DO NOTHING;
INSERT INTO stock VALUES ('cog', 5, 4), ('cog', 6, 5) ON CONFLICT (sku) DO NOTHING RETURNING *;
SELECT * FROM stock ORDER BY sku;

-- Only a conflict with the named key counts. Another one is still an error.
INSERT INTO stock VALUES ('washer', 5, 1) ON CONFLICT (sku) DO NOTHING;
INSERT INTO stock VALUES ('washer', 5, 1) ON CONFLICT (sku) DO UPDATE SET amount = 0;

-- DO UPDATE changes the row that is there. EXCLUDED is the row that didn't go in.
INSERT INTO stock VALUES ('nut', 5, 100) ON CONFLICT (sku)
  DO UPDATE SET amount = stock.amount + excluded.amount RETURNING *;
INSERT INTO stock VALUES ('pin', 1, 6), ('bolt', 1, 7) ON CONFLICT (sku)
  DO UPDATE SET amount = stock.amount + excluded.amount RETURNING stock.sku, amount;
INSERT INTO stock (sku) VALUES ('nut') ON CONFLICT (sku)
  DO UPDATE SET amount = excluded.amount, shelf = DEFAULT RETURNING *;

-- With a condition that isn't true the row stays as it is, and RETURNING doesn't give it.
INSERT INTO stock VALUES ('bolt', 500, 8) ON CONFLICT (sku)
  DO UPDATE SET amount = excluded.amount WHERE stock.amount > excluded.amount RETURNING sku, amount;
SELECT * FROM stock ORDER BY sku;

-- One statement may not change a row twice, since the order of its rows would decide.
INSERT INTO stock VALUES ('screw', 1, 10), ('screw', 2, 11) ON CONFLICT (sku) DO UPDATE SET amount = excluded.amount;
SELECT count(*) FROM stock WHERE sku = 'screw';

-- The changed row is checked like any other.
INSERT INTO stock VALUES ('bolt', 1) ON CONFLICT (sku) DO UPDATE SET amount = -1;
INSERT INTO stock VALUES ('bolt', 1) ON CONFLICT (sku) DO UPDATE SET amount = NULL;
INSERT INTO stock VALUES ('bolt', 1) ON CONFLICT (sku) DO UPDATE SET shelf = 3;
-- So is the new one, before anyone looks for a conflict.
INSERT INTO stock VALUES ('bolt', -1) ON CONFLICT (sku) DO NOTHING;
INSERT INTO stock VALUES ('bolt', NULL) ON CONFLICT (sku) DO NOTHING;

-- A NULL conflicts with nothing.
INSERT INTO stock VALUES ('oil', 1, NULL), ('wax', 1, NULL) ON CONFLICT (shelf) DO NOTHING RETURNING sku;

-- A key of several columns, named in any order.
CREATE TABLE score (player int, game int, points int, PRIMARY KEY (player, game));
INSERT INTO score VALUES (1, 1, 10);
INSERT INTO score VALUES (1, 1, 5), (1, 2, 5) ON CONFLICT (game, player)
  DO UPDATE SET points = score.points + excluded.points;
SELECT * FROM score ORDER BY player, game;

-- What can't be meant.
INSERT INTO score VALUES (1, 1, 1) ON CONFLICT (player) DO NOTHING;
INSERT INTO score VALUES (1, 1, 1) ON CONFLICT (nothing) DO NOTHING;
INSERT INTO score VALUES (1, 1, 1) ON CONFLICT DO UPDATE SET points = 1;
INSERT INTO score VALUES (1, 1, 1) ON CONFLICT (player, game) DO UPDATE SET points = points + 1;

-- With another name for the table, only that name is known.
INSERT INTO score AS s VALUES (1, 1, 5) ON CONFLICT (player, game)
  DO UPDATE SET points = s.points + excluded.points WHERE s.points < 100 RETURNING s.points, player;
INSERT INTO score AS s (points, player, game) SELECT 7, 2, 1 RETURNING *;
INSERT INTO score AS s VALUES (1, 1, 5) ON CONFLICT (player, game) DO UPDATE SET points = score.points;
INSERT INTO score AS s VALUES (3, 1, 5) RETURNING score.points;
INSERT INTO score AS s VALUES (1, 1, 5) ON CONFLICT (player, game) DO UPDATE SET s.points = 1;
INSERT INTO score AS excluded VALUES (1, 1, 5) ON CONFLICT (player, game) DO UPDATE SET points = excluded.points;
INSERT INTO score s VALUES (3, 2, 5);
SELECT * FROM score ORDER BY player, game;
