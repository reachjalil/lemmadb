-- A schema-qualified cast sees its own type even if an earlier schema has the same name.
CREATE SCHEMA warehouse;
CREATE SCHEMA "Local Shop";
CREATE TYPE stage AS ENUM ('draft', 'sent');
CREATE TYPE warehouse.stage AS ENUM ('picked', 'shipped');
CREATE TYPE "Local Shop"."Box Size" AS ENUM ('S', 'L');
CREATE TABLE warehouse.stage (id int);
CREATE DOMAIN warehouse.stage AS int;
CREATE TYPE warehouse.stage AS ENUM ('other');
CREATE TYPE missing.stage AS ENUM ('other');
SELECT 'missing'::missing.stage;
SELECT 'sent'::stage, 'picked'::warehouse.stage, 'L'::"Local Shop"."Box Size";
SELECT pg_typeof(NULL::warehouse.stage), pg_typeof(enum_range(NULL::warehouse.stage));
SELECT 'sent'::warehouse.stage;
SET search_path=warehouse, public;
SELECT pg_typeof(NULL::stage), pg_typeof(NULL::public.stage), enum_first(NULL::stage), enum_last(NULL::public.stage);
ALTER TYPE stage ADD VALUE 'packed' BEFORE 'shipped';
ALTER TYPE warehouse.stage RENAME VALUE 'shipped' TO 'sent';
SELECT enum_range(NULL::stage)::text, enum_range(NULL::public.stage)::text;
CREATE TYPE route AS ENUM ('local','remote');
SELECT n.nspname, t.typname, e.enumlabel, e.enumsortorder, t.oid::regtype, t.typarray::regtype
FROM pg_type t JOIN pg_namespace n ON t.typnamespace=n.oid JOIN pg_enum e ON t.oid=e.enumtypid
WHERE t.typname IN ('stage','route','Box Size') ORDER BY 1,2,4;
SELECT 'stage'::regtype::oid=pg_typeof(NULL::stage)::oid, to_regtype('warehouse.route'), to_regtype('public.route');
DROP TYPE route;
RESET search_path;
DROP SCHEMA warehouse;
BEGIN;
DROP SCHEMA warehouse CASCADE;
SELECT to_regtype('warehouse.stage'), enum_range(NULL::stage)::text;
ROLLBACK;
SELECT enum_range(NULL::warehouse.stage)::text;
DROP TYPE warehouse.stage;
DROP TYPE "Local Shop"."Box Size";
DROP TYPE stage;
DROP SCHEMA warehouse;
DROP SCHEMA "Local Shop";

-- Column rules keep their original domain even when the writer changes search_path.
CREATE SCHEMA stock;
CREATE DOMAIN quantity AS int CHECK (VALUE < 0);
CREATE DOMAIN stock.quantity AS int DEFAULT 5 NOT NULL CHECK (VALUE > 0);
CREATE TABLE basket(id int, n stock.quantity);
SET search_path=stock,public;
CREATE TABLE entries(n quantity);
CREATE DOMAIN label AS varchar(5) CHECK (VALUE <> '');
SELECT 'product'::label, 4::quantity, (-4)::public.quantity;
SELECT -1::stock.quantity;
RESET search_path;
SELECT 0::stock.quantity;
INSERT INTO basket(id) VALUES(1);
INSERT INTO basket VALUES(2,0);
INSERT INTO stock.entries VALUES(2);
INSERT INTO stock.entries VALUES(NULL);
SELECT * FROM basket;
SELECT * FROM stock.entries;
SELECT n.nspname, t.typname, t.typtype, t.typbasetype::regtype, t.typtypmod, t.typnotnull, t.typarray::regtype
FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace WHERE t.typtype='d'
AND n.nspname IN ('stock','public') ORDER BY 1,2;
SELECT attrelid::regclass, attname, atttypid::regtype, atttypmod FROM pg_attribute
WHERE attrelid IN ('stock.entries'::regclass, 'basket'::regclass) AND attnum>0 ORDER BY attrelid::regclass::text, attname;
SELECT objid::regclass, objsubid, refobjid::regtype, deptype FROM pg_depend
WHERE refclassid='pg_type'::regclass AND refobjid='stock.quantity'::regtype AND classid='pg_class'::regclass
ORDER BY objid::regclass::text, objsubid;
SELECT pg_typeof(3::stock.quantity), pg_typeof(n) FROM basket;
SELECT table_schema, table_name, column_name, column_default, is_nullable, data_type,
       domain_schema, domain_name, udt_schema, udt_name
FROM information_schema.columns WHERE domain_schema='stock' ORDER BY 1,2,3;
SELECT domain_schema, domain_name, data_type, character_maximum_length, numeric_precision, numeric_scale,
       domain_default, udt_schema, udt_name FROM information_schema.domains
WHERE domain_schema IN ('public','stock') ORDER BY 1,2;
SELECT domain_schema, domain_name, table_schema, table_name, column_name
FROM information_schema.column_domain_usage WHERE domain_schema='stock' ORDER BY 3,4,5;
SELECT domain_name, udt_schema, udt_name FROM information_schema.domain_udt_usage
WHERE domain_schema='stock' ORDER BY 1;
DROP SCHEMA stock;
ALTER DOMAIN stock.quantity ADD CHECK (VALUE < 4);
ALTER DOMAIN stock.quantity ADD CHECK (VALUE < 10);
INSERT INTO stock.entries VALUES(11);
DROP DOMAIN stock.quantity;
DROP DOMAIN quantity;
DROP TABLE stock.entries;
DROP TABLE basket;
DROP DOMAIN stock.quantity;
DROP SCHEMA stock CASCADE;
SELECT to_regtype('stock.label');

-- Existing column bindings remain usable without granting schema lookup to the writer.
CREATE SCHEMA shipping;
CREATE TYPE shipping.status AS ENUM ('new','sent');
CREATE DOMAIN shipping.units AS int DEFAULT 3 CHECK (VALUE > 0);
CREATE SCHEMA dispatch;
CREATE TABLE dispatch.parcel(n shipping.units);
CREATE ROLE packer;
GRANT USAGE ON SCHEMA dispatch TO packer;
GRANT INSERT ON dispatch.parcel TO packer;
SET ROLE packer;
SELECT 'new'::shipping.status;
SELECT 1::shipping.units;
INSERT INTO dispatch.parcel DEFAULT VALUES;
INSERT INTO dispatch.parcel VALUES(-1);
RESET ROLE;
GRANT USAGE ON SCHEMA shipping TO packer;
SET ROLE packer;
SET search_path=shipping, public;
SELECT 'sent'::status, 4::units;
SELECT 'lost'::status;
RESET search_path;
RESET ROLE;
SELECT * FROM dispatch.parcel;
REVOKE USAGE ON SCHEMA shipping FROM packer;
DROP TABLE dispatch.parcel;
DROP SCHEMA dispatch;
DROP ROLE packer;
DROP SCHEMA shipping CASCADE;
