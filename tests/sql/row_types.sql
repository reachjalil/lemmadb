SELECT t.oid, t.typname, t.typrelid, c.reltype FROM pg_type t JOIN pg_class c ON t.typrelid=c.oid WHERE t.oid IN (71,75,81,83) ORDER BY 1;
SELECT t.typname, a.attname, a.atttypid::regtype::text FROM pg_type t JOIN pg_attribute a ON t.typrelid=a.attrelid WHERE t.typname='pg_class' AND a.attnum>0 ORDER BY a.attnum;

-- Each table and view owns one composite type. Its array links back through typelem.
CREATE SCHEMA shop;
CREATE TABLE products(id int PRIMARY KEY, title text);
CREATE TABLE shop.products(id bigint, price numeric);
CREATE VIEW shop.listing AS SELECT id, price FROM shop.products;
CREATE MATERIALIZED VIEW totals AS SELECT count(*) AS n FROM products;
CREATE SEQUENCE tickets;
SELECT n.nspname, c.relname, c.relkind, t.typname, t.typtype, t.typcategory, t.typlen,
       t.typbyval, t.typinput, t.typoutput, t.typreceive, t.typsend, t.typalign, t.typstorage,
       a.typname, a.typalign, t.typrelid=c.oid, t.typowner=c.relowner, t.typnamespace=a.typnamespace
FROM pg_class c JOIN pg_type t ON c.reltype=t.oid JOIN pg_type a ON a.oid=t.typarray AND a.typelem=t.oid
JOIN pg_namespace n ON n.oid=t.typnamespace WHERE n.nspname IN ('shop','public') ORDER BY 1,2;
SELECT relname, relkind, reltype FROM pg_class WHERE relname IN ('products_pkey','tickets') ORDER BY 1;
SELECT c.relname, a.attname, a.atttypid::regtype FROM pg_type t JOIN pg_class c ON c.oid=t.typrelid
JOIN pg_attribute a ON a.attrelid=t.typrelid WHERE t.oid='shop.listing'::regtype AND a.attnum>0 ORDER BY a.attnum;
SELECT 'products'::regtype, 'products[]'::regtype, 'shop.products'::regtype, 'shop.listing[]'::regtype,
       to_regtype('shop._products'), to_regtype('tickets'), to_regtype('products_pkey');
SET search_path=shop, public;
SELECT n.nspname, t.oid::regtype, format_type(t.oid,NULL), pg_type_is_visible(t.oid)
FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace WHERE t.typname IN ('products','_products') ORDER BY 1,3;
SELECT 'products'::regtype::oid='shop.products'::regtype::oid, 'public.products[]'::regtype, to_regtype('listing');
RESET search_path;
SELECT d.objid::regtype, d.refclassid::regclass, d.deptype FROM pg_depend d
WHERE classid='pg_type'::regclass AND objid IN ('products'::regtype,'products[]'::regtype) ORDER BY 2;
CREATE TABLE tracking AS SELECT 'products'::regtype::oid AS original, 'products[]'::regtype::oid AS original_array;
BEGIN;
ALTER TABLE products RENAME TO inventory;
SELECT to_regtype('products'), 'inventory'::regtype::oid=original, 'inventory[]'::regtype::oid=original_array FROM tracking;
ROLLBACK;
SELECT to_regtype('inventory'), 'products'::regtype::oid=original FROM tracking;
CREATE TEMP TABLE products (local_id int);
SELECT 'pg_temp.products'::regtype::oid='products'::regtype::oid, pg_type_is_visible('public.products'::regtype),
       'public.products'::regtype;
DROP TABLE pg_temp.products;
DROP MATERIALIZED VIEW totals;
DROP TABLE products;
SELECT to_regtype('products'), to_regtype('products[]'), to_regtype('shop.products');
CREATE TABLE products (id int);
SELECT 'products'::regtype::oid<>original FROM tracking;
CREATE TYPE phase AS ENUM ('new', 'sent');
CREATE TABLE _phase (id int);
SELECT t.typname, a.typname, a.oid=t.typarray FROM pg_type t JOIN pg_type a ON t.oid=a.typelem
WHERE t.typname IN ('phase', '_phase') ORDER BY 1;
DROP TABLE _phase;
DROP TYPE phase;
DROP VIEW shop.listing;
DROP TABLE shop.products;
DROP SCHEMA shop;
-- A row type can share its name with a built-in type.
CREATE TABLE public.text(id int);
CREATE TABLE public.pg_class(id int);
CREATE TABLE "Odd Table"(n real);
SELECT relname, reltype::regtype, format_type(reltype,NULL), pg_type_is_visible(reltype)
FROM pg_catalog.pg_class WHERE relnamespace='public'::regnamespace AND relname IN ('text','pg_class','Odd Table') ORDER BY 1;
SELECT 'text'::regtype, 'public.text'::regtype, 'public.pg_class'::regtype, 'pg_class'::regtype,
       'pg_class[]'::regtype, '"Odd Table"[]'::regtype;
SELECT oid::regtype, format_type(oid,NULL), pg_type_is_visible(oid) FROM pg_type
WHERE typname IN ('_text','_pg_class') ORDER BY 2;
DROP TABLE public.pg_class;
DROP TABLE public.text;
DROP TABLE "Odd Table";
