-- Drivers find enum labels and their order through the type and namespace catalogs.
CREATE TYPE phase AS ENUM ('waiting','running','done');
CREATE TYPE "Signal Light" AS ENUM ('red','green');
SELECT n.nspname, t.typname, e.enumlabel, e.enumsortorder
FROM pg_catalog.pg_enum e JOIN pg_catalog.pg_type t ON e.enumtypid=t.oid
JOIN pg_catalog.pg_namespace n ON n.oid=t.typnamespace
WHERE t.typtype='e' AND n.nspname='public' ORDER BY t.typname COLLATE "C", e.enumsortorder;
SELECT t.typname, t.typlen, t.typbyval, t.typtype, t.typcategory, t.typinput, t.typoutput, p.proname, t.typsend,
       t.typalign, t.typstorage, t.typelem::regtype, t.typarray::regtype, pg_type_is_visible(t.oid)
FROM pg_type t JOIN pg_proc p ON t.typreceive=p.oid WHERE t.typname IN ('phase', '_phase') ORDER BY t.typname;
SELECT pg_typeof(NULL::phase)::oid='phase'::regtype::oid, pg_typeof(enum_range(NULL::phase))::oid='phase[]'::regtype::oid,
       to_regtype('public.phase'), to_regtype('"_Signal Light"'), '"Signal Light"[]'::regtype;
SELECT format_type(t.oid,NULL), format_type(a.oid,-1) FROM pg_type t JOIN pg_type a ON t.typarray=a.oid
WHERE a.typelem=t.oid AND t.typtype='e' ORDER BY 1;
SELECT count(*), count(DISTINCT oid), count(DISTINCT enumtypid) FROM pg_enum;
-- Adding between two labels or renaming a label keeps the old identifiers.
CREATE TABLE saved AS SELECT oid, enumlabel FROM pg_enum WHERE enumtypid='phase'::regtype;
BEGIN;
ALTER TYPE phase ADD VALUE 'ready' AFTER 'waiting';
SELECT enumlabel, enumsortorder FROM pg_enum WHERE enumtypid='phase'::regtype ORDER BY enumsortorder;
ROLLBACK;
ALTER TYPE phase ADD VALUE 'ready' BEFORE 'running';
ALTER TYPE phase ADD VALUE 'new' BEFORE 'waiting';
ALTER TYPE phase RENAME VALUE 'done' TO 'finished';
ALTER TYPE phase ADD VALUE 'closed';
SELECT e.enumlabel, e.enumsortorder, s.enumlabel AS original FROM pg_enum e LEFT JOIN saved s ON e.oid=s.oid
WHERE enumtypid='phase'::regtype ORDER BY e.enumsortorder;
SET search_path=pg_catalog;
SELECT to_regtype('phase'), to_regtype('public.phase'), pg_type_is_visible(oid), format_type(oid,NULL)
FROM pg_type WHERE typname='phase';
RESET search_path;
DROP TABLE saved;
DROP TYPE phase;
SELECT to_regtype('phase'), count(*) FROM pg_enum;
DROP TYPE "Signal Light";
SELECT count(*) FROM pg_type WHERE typtype='e';
-- An empty enum still has a type and an array, even when a new type takes the array's name.
CREATE TYPE stage AS ENUM ();
CREATE TYPE _stage AS ENUM ('x');
SELECT t.typname, a.typname, count(e.oid) FROM pg_type t JOIN pg_type a ON a.oid=t.typarray
LEFT JOIN pg_enum e ON e.enumtypid=t.oid WHERE t.typtype='e' GROUP BY t.typname, a.typname ORDER BY 1;
SELECT d.objid::regtype, d.refclassid::regclass, d.deptype FROM pg_depend d
WHERE classid='pg_type'::regclass AND objid IN ('stage'::regtype, 'stage[]'::regtype) ORDER BY 3;
ALTER TYPE stage ADD VALUE 'first';
SELECT enumtypid::regtype, enumlabel, enumsortorder FROM pg_enum WHERE enumtypid='stage'::regtype;
DROP TYPE _stage;
DROP TYPE stage;
