-- What people type first in psql. It asks up to a dozen questions about the catalog for each of these.
CREATE TABLE customer (id serial PRIMARY KEY, email varchar(200) NOT NULL UNIQUE, name text NOT NULL DEFAULT 'nobody',
  balance numeric(10,2) DEFAULT 0, tags text[], made timestamptz(3) DEFAULT now(), born date, active boolean NOT NULL DEFAULT true);
CREATE TABLE "Order Item" (order_id bigint GENERATED ALWAYS AS IDENTITY, line integer, what text CONSTRAINT short CHECK (length(what) < 9),
  body jsonb, code char(3), PRIMARY KEY (order_id, line), CONSTRAINT once UNIQUE (what, code),
  CHECK (line > 0 AND line <> order_id));
CREATE INDEX by_name ON customer (name, born);
CREATE VIEW active AS SELECT id, email, balance * 2 AS twice FROM customer WHERE active;
CREATE SEQUENCE ticket AS smallint INCREMENT BY 5 CYCLE;
CREATE TABLE bare ();
\d
\dt
\di
\ds
\dv
\dt custom*
\dt nope
\d customer
\d "Order Item"
\d+ customer
\d+ "Order Item"
\d bare
\d active
\d ticket
\d customer_id_seq
\d by_name
\d "Order Item_pkey"
\d nope
\dp customer
\dT
\df
\dD
-- Nothing in the transaction is lost by them, and they see what it has done.
BEGIN;
ALTER TABLE customer RENAME COLUMN name TO called;
ALTER TABLE customer DROP COLUMN tags;
\d customer
ROLLBACK;
\d by_name
