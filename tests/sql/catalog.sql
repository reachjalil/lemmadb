-- What tools ask PostgreSQL's catalog before they do anything. The numbers of tables differ between two databases, so
-- nothing here shows one.
CREATE TABLE customer (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, email varchar(120) NOT NULL UNIQUE, name text NOT NULL DEFAULT 'it''s me', balance numeric(12, 2) DEFAULT 0, active boolean DEFAULT true, made timestamptz(3) DEFAULT now(), tags text[] DEFAULT '{}', code char(3), old int DEFAULT NULL);
CREATE TABLE "Order Item" ("Order" int, item bigint, n smallint NOT NULL CHECK (n > 0), price double precision, PRIMARY KEY ("Order", item), CONSTRAINT sane CHECK (item > 0 AND n < 100));
CREATE INDEX customer_name_idx ON customer (name, code);
SELECT n.nspname, c.relname, c.relkind, c.relpersistence, c.relhasindex, c.relnatts, c.relchecks, c.relispartition, c.relreplident, c.reloptions, pg_get_userbyid(c.relowner), a.amname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace LEFT JOIN pg_am a ON a.oid = c.relam WHERE n.nspname = 'public' AND c.relkind IN ('r', 'i') ORDER BY c.relname COLLATE "C";
SELECT c.relname FROM pg_catalog.pg_class c, pg_catalog.pg_namespace n WHERE c.relnamespace = n.oid AND n.nspname = 'pg_catalog' AND c.relname IN ('pg_class', 'pg_tables', 'pg_nothing') ORDER BY 1;
SELECT pg_class.relname, pg_catalog.pg_class.relkind FROM pg_catalog.pg_class WHERE pg_catalog.pg_class.relkind = ANY (ARRAY['r', 'v']) AND pg_table_is_visible(pg_class.oid) AND relnamespace <> 'pg_catalog'::regnamespace ORDER BY pg_class.relname;

-- The columns, with their types and defaults
SELECT a.attnum, a.attname, format_type(a.atttypid, a.atttypmod), a.attnotnull, a.atthasdef, a.attidentity, a.attgenerated, a.attisdropped, pg_get_expr(d.adbin, d.adrelid) FROM pg_attribute a LEFT JOIN pg_attrdef d ON a.attrelid = d.adrelid AND a.attnum = d.adnum WHERE a.attrelid = 'customer'::regclass AND a.attnum > 0 ORDER BY a.attnum;
SELECT attname, atttypid, atttypid::regtype, atttypid::regtype::text, attlen, atttypmod, attndims, attbyval, attalign, attstorage, attcollation, attislocal, attinhcount FROM pg_attribute WHERE attrelid = '"Order Item"'::regclass AND attnum > 0 UNION ALL SELECT attname, atttypid, atttypid::regtype, atttypid::regtype::text, attlen, atttypmod, attndims, attbyval, attalign, attstorage, attcollation, attislocal, attinhcount FROM pg_attribute WHERE attrelid = 'public.customer'::regclass AND attnum > 0 ORDER BY 1;
SELECT a.attname, (SELECT pg_get_expr(d.adbin, d.adrelid) FROM pg_attrdef d WHERE d.adrelid = a.attrelid AND d.adnum = a.attnum AND a.atthasdef) AS "default", (SELECT collname FROM pg_collation c WHERE c.oid = a.attcollation AND a.attcollation <> 0) AS collation FROM pg_attribute a WHERE a.attrelid = 'customer'::regclass AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum;
SELECT c.relname, a.attname FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid WHERE c.relkind = 'i' AND c.relnamespace = 'public'::regnamespace ORDER BY 1, a.attnum;

-- Indexes and constraints
SELECT indexrelid::regclass, indrelid::regclass, indnatts, indnkeyatts, indisunique, indisprimary, indisvalid, indkey, indoption, indclass, indcollation, indexprs IS NULL, indpred IS NULL FROM pg_index WHERE indrelid IN ('customer'::regclass, '"Order Item"'::regclass) ORDER BY indexrelid::regclass::text;
SELECT pg_get_indexdef(i.indexrelid), pg_get_indexdef(i.indexrelid, 0, true), pg_get_indexdef(i.indexrelid, 1, false), pg_get_indexdef(i.indexrelid, 2, true), pg_get_indexdef(i.indexrelid, 3, true) FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid WHERE c.relnamespace = 'public'::regnamespace ORDER BY c.relname;
SELECT i.relname, a.attname, x.indkey[0], x.indkey[1], a.attnum = ANY (x.indkey) FROM pg_index x JOIN pg_class i ON i.oid = x.indexrelid JOIN pg_class t ON t.oid = x.indrelid JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = x.indkey[0] WHERE t.relname = 'customer' ORDER BY 1;
SELECT conrelid::regclass, conname, contype, condeferrable, convalidated, conkey, confrelid, pg_get_constraintdef(oid), pg_get_constraintdef(oid, true) FROM pg_constraint WHERE connamespace = 'public'::regnamespace AND conrelid = 'customer'::regclass ORDER BY conname;
SELECT conname, contype, conkey, pg_get_constraintdef(oid, true), conindid::regclass, confkey FROM pg_constraint WHERE conrelid = '"Order Item"'::regclass ORDER BY 1;
SELECT * FROM pg_indexes WHERE schemaname = 'public' ORDER BY indexname;
SELECT * FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename;

-- Types keep PostgreSQL's numbers.
SELECT oid, typname, typlen, typtype, typcategory, typispreferred, typdelim, typelem, typarray, typinput, typinput::oid, typnotnull, typbasetype, typtypmod, typcollation FROM pg_type WHERE typname IN ('int4', '_int4', 'text', '_text', 'varchar', 'bpchar', 'bool', 'numeric', 'timestamptz', 'uuid', 'bytea', 'oid', 'name', 'char', 'int2vector', 'regclass') ORDER BY oid;
SELECT t.typname, e.typname, t.typarray::regtype, t.typelem::regtype FROM pg_type t LEFT JOIN pg_type e ON e.oid = t.typelem WHERE t.oid IN (23, 1007, 1043, 1015, 1002) ORDER BY t.oid;
SELECT typinput = 'array_in'::regproc, typinput OPERATOR(pg_catalog.=) 'pg_catalog.array_in'::regproc, typname FROM pg_type WHERE oid IN (25, 1009) ORDER BY oid;
SELECT nspname FROM pg_namespace WHERE nspname !~ '^pg_' ORDER BY nspname;
SELECT nspname FROM pg_namespace WHERE nspname OPERATOR(pg_catalog.~) '^(pub.*)$' COLLATE pg_catalog.default;
SELECT amname, amtype, amhandler FROM pg_am WHERE amname IN ('heap', 'btree') ORDER BY 1;
SELECT collname, collprovider, collencoding FROM pg_collation WHERE collname IN ('default', 'C', 'POSIX') ORDER BY oid;
SELECT count(*) FROM pg_inherits;
SELECT (SELECT count(*) FROM pg_trigger), (SELECT count(*) FROM pg_policy), (SELECT count(*) FROM pg_enum), (SELECT count(*) FROM pg_foreign_table), (SELECT count(*) FROM pg_partitioned_table), (SELECT count(*) FROM pg_statistic_ext), (SELECT count(*) FROM pg_publication), (SELECT count(*) FROM pg_matviews);

-- A number and what has it
SELECT 'customer'::regclass, 'public.customer'::regclass, 'pg_catalog.pg_class'::regclass, '"Order Item"'::regclass, 'customer_pkey'::regclass, 'pg_class'::regclass::oid, 'pg_class'::regclass::int, 1259::regclass, 1259::oid::regclass, 0::regclass, '-'::regclass, '1259'::regclass, 4000000000::regclass;
SELECT 'customer'::regclass::oid = c.oid, c.oid::regclass, c.oid::regclass::text, c.oid = 'customer'::regclass, 'customer'::regclass IN (c.oid), c.oid::int > 0 FROM pg_class c WHERE relname = 'customer';
SELECT 'int4'::regtype, 'integer'::regtype::oid, 'varchar'::regtype, 'text[]'::regtype, 'int4[]'::regtype::oid, 1043::regtype, 'pg_catalog.bool'::regtype, 'timestamp with time zone'::regtype, 'numeric(10,2)'::regtype, '"char"'::regtype, 0::regtype;
SELECT 'public'::regnamespace, 'pg_catalog'::regnamespace::oid, 'postgres'::regrole, 'postgres'::regrole::oid, 'array_in'::regproc, 'pg_catalog.int4in'::regproc::oid;
SELECT to_regclass('customer'), to_regclass('nothing'), to_regclass('public.customer')::text, to_regclass(NULL), to_regtype('int8'), to_regtype('nothing'), to_regnamespace('nothing'), to_regrole('nobody');
SELECT pg_typeof('customer'::regclass), pg_typeof(1::oid), pg_typeof(relname), pg_typeof(relkind), pg_typeof(pg_typeof(1)) FROM pg_class WHERE relname = 'customer';
SELECT 'nothing'::regclass;
SELECT 'other.nothing'::regclass;
SELECT 'public.nothing'::regclass;
SELECT 'a.b.c'::regclass;
SELECT 'nothing'::regtype;
SELECT 'nothing'::regnamespace;
SELECT 'nobody'::regrole;
SELECT 'nothing'::regproc;
SELECT '4294967295'::oid, 4294967295::oid, ' 7 '::oid;
SELECT '4294967296'::oid;
SELECT 4294967296::oid;
SELECT 'x'::oid;
SELECT -1::oid;
SELECT 1::oid = 1, 1::oid < 2::bigint, 1::oid IN (1, 2), 5::oid::text || '!', max(oid) = 1259, count(DISTINCT oid) FROM pg_class WHERE oid = 1259;
SELECT 1::oid + 1;
SELECT 'a'::"char", ''::"char", 'abc'::"char", 'r'::"char" = 'r', 'r'::"char" = 'r'::text, 'r'::"char" IN ('r', 'v'), 'x'::"char"::text || 'y', '\101'::"char";
SELECT 'a_name'::name, length('a_name'::name), 'a_name'::name = 'a_name', 'a_name'::name LIKE 'a%', 'a_name'::name || '!';
SELECT '1 2 3'::int2vector, '1 2'::oidvector, ('1 2 3'::int2vector)[0], ''::int2vector, 2 = ANY ('1 2 3'::int2vector);

-- Functions
SELECT format_type(23, NULL), format_type(1043, 68), format_type(1700, 655366), format_type(1015, 24), format_type(1042, NULL), format_type(1042, -1), format_type(1042, 5), format_type(1184, 3), format_type(0, NULL), format_type(NULL, 1), format_type(999999, NULL), format_type(18, NULL), format_type(22, NULL);
SELECT pg_get_userbyid(10), pg_get_userbyid(12345), pg_get_constraintdef(1), pg_get_indexdef(1), pg_get_indexdef('customer'::regclass), pg_table_is_visible('customer'::regclass), pg_table_is_visible('pg_class'::regclass), pg_table_is_visible(1), pg_type_is_visible(23), pg_type_is_visible(1);
SELECT current_schemas(false), current_schemas(true), (current_schemas(true))[1], pg_is_in_recovery(), 'public' = ANY (current_schemas(false));
SELECT obj_description('customer'::regclass, 'pg_class'), obj_description('customer'::regclass), col_description('customer'::regclass, 1), shobj_description(10, 'pg_authid');

-- Without `public` in the path, a name needs its schema.
SET search_path TO '';
SELECT 'public.customer'::regclass, 'public.customer'::regclass::text, pg_table_is_visible('public.customer'::regclass), pg_table_is_visible('pg_class'::regclass), current_schemas(false), current_schemas(true), pg_get_indexdef('public.customer_pkey'::regclass, 0, true);
SELECT 'customer'::regclass;
RESET search_path;

-- A transaction sees its own tables, and nobody sees those of a transaction that is rolled back.
BEGIN;
CREATE TABLE new (id int PRIMARY KEY, a text);
ALTER TABLE new ADD COLUMN b int NOT NULL DEFAULT 5;
SELECT relname, relnatts FROM pg_class WHERE relname LIKE 'new%' ORDER BY 1;
SELECT attname, attnotnull, atthasdef FROM pg_attribute WHERE attrelid = 'new'::regclass AND attnum > 0 ORDER BY attnum;
DROP TABLE "Order Item";
SELECT count(*) FROM pg_class WHERE relname LIKE 'Order Item%';
ROLLBACK;
SELECT relname FROM pg_class WHERE relname LIKE 'new%' OR relname LIKE 'Order Item%' ORDER BY 1;

-- As parameters
PREPARE columns (text) AS SELECT attname FROM pg_attribute WHERE attrelid = $1::regclass AND attnum > 0 ORDER BY attnum;
EXECUTE columns('"Order Item"');
EXECUTE columns('nothing');
PREPARE named (regclass, "char"[], name) AS SELECT relname FROM pg_class WHERE oid = $1 AND relkind = ANY ($2) AND relname = $3;
EXECUTE named('customer', '{r,v}', 'customer');

-- A name that the catalog lacks
SELECT relnothing FROM pg_class;
SELECT * FROM pg_nothing;
SELECT * FROM public.pg_class;
SELECT * FROM information_schema.nothing;

-- An order can be asked for. All texts have that of the locale C here.
CREATE TABLE words (word text, other varchar(9));
INSERT INTO words VALUES ('b', 'B'), ('A', 'a'), ('a', 'A'), ('B', 'b');
SELECT word COLLATE "C" AS word FROM words ORDER BY word COLLATE "C";
SELECT word FROM words WHERE word COLLATE "C" < 'a' COLLATE "C" ORDER BY other COLLATE "POSIX" DESC;
SELECT 1 COLLATE "C";
SELECT 'a' ~ '^a$', 'a' !~ '^a$', 'A' ~* '^(a)$', 'A' !~* 'b', 'pg_x' ~ '^pg_', 'pgx' ~ '^pg_', 'abc' ~ 'b', 'abc' ~ 'a.*c$', 'abc' ~ 'c.', 'a.c' ~ 'a\.c', 'abc' ~ 'a\.c', NULL ~ 'a';
SELECT 1 ~ 'a';
SELECT 2 OPERATOR(pg_catalog.*) 3 OPERATOR(pg_catalog.+) 1, 1 OPERATOR(pg_catalog.=) ANY (ARRAY[1, 2]), 'abc' OPERATOR(pg_catalog.~~) 'a%';

-- Sequences, also those behind columns
CREATE SEQUENCE ticket AS int INCREMENT 5 MINVALUE 10 MAXVALUE 1000 CYCLE;
CREATE TABLE counted (id serial PRIMARY KEY, big bigserial, small smallint GENERATED BY DEFAULT AS IDENTITY (START WITH 7),
  "Number" int DEFAULT nextval('ticket'), own int);
CREATE SEQUENCE owned OWNED BY counted.own;
SELECT relname, relkind, relam, relnatts, relreplident, relhasindex, relchecks FROM pg_class WHERE relkind = 'S' ORDER BY 1;
SELECT attrelid::regclass, attname, attnum, atttypid::regtype, attnotnull, atthasdef, attidentity FROM pg_attribute
  WHERE attrelid IN ('ticket'::regclass, 'counted_id_seq'::regclass) AND attnum > 0 ORDER BY attrelid::regclass::text, 3;
SELECT seqrelid::regclass, seqtypid::regtype, seqstart, seqincrement, seqmax, seqmin, seqcache, seqcycle FROM pg_sequence ORDER BY seqrelid::regclass::text;
SELECT objid::regclass, objsubid, refobjid::regclass, attname, deptype FROM pg_depend JOIN pg_attribute ON attrelid = refobjid
  AND attnum = refobjsubid WHERE classid = 'pg_class'::regclass AND refclassid = 'pg_class'::regclass
  AND objid IN (SELECT seqrelid FROM pg_sequence) ORDER BY objid::regclass::text;
SELECT objid::regclass, conname, deptype FROM pg_depend JOIN pg_constraint ON oid = refobjid
  WHERE classid = 'pg_class'::regclass AND refclassid = 'pg_constraint'::regclass AND conrelid = 'counted'::regclass;
SELECT attname, atthasdef, attidentity, pg_get_expr(adbin, adrelid) FROM pg_attribute LEFT JOIN pg_attrdef
  ON adrelid = attrelid AND adnum = attnum WHERE attrelid = 'counted'::regclass AND attnum > 0 ORDER BY attnum;
ALTER SEQUENCE counted_id_seq RENAME TO "Its Numbers";
ALTER TABLE counted DROP COLUMN own;
SELECT relname FROM pg_class WHERE relkind = 'S' ORDER BY 1;
SELECT pg_get_expr(adbin, adrelid) FROM pg_attrdef WHERE adrelid = 'counted'::regclass ORDER BY adnum;
SET search_path = '';
SELECT pg_get_expr(adbin, adrelid) FROM pg_attrdef WHERE adrelid = 'public.counted'::regclass ORDER BY adnum;
SELECT 'public."Its Numbers"'::regclass, to_regclass('ticket'), 'public.ticket'::regclass;
RESET search_path;

-- A default that is no more than a NULL is none, and one that has to be made fit the column is.
CREATE TABLE nulls (a int DEFAULT NULL, b varchar(5) DEFAULT NULL, c varchar DEFAULT NULL::varchar, d varchar(5) DEFAULT NULL::varchar(5),
  e numeric(5, 2) DEFAULT NULL, f bigint DEFAULT NULL::int, g timestamptz(3) DEFAULT NULL, h char DEFAULT NULL, i text[] DEFAULT NULL);
SELECT attname, atthasdef, pg_get_expr(adbin, adrelid) FROM pg_attribute LEFT JOIN pg_attrdef
  ON adrelid = attrelid AND adnum = attnum WHERE attrelid = 'nulls'::regclass AND attnum > 0 ORDER BY attnum;

-- A condition is asked once for each row. Twice would leave a quarter of them.
SELECT count(*) > (SELECT count(*) * 0.4 FROM pg_attribute) AS about_half FROM pg_attribute WHERE random() < 0.5;

-- The functions of the types
SELECT typname, proname, 'array_recv'::regproc::oid = pg_proc.oid AS is_array FROM pg_type JOIN pg_proc ON pg_proc.oid = typreceive
  WHERE typname IN ('int4', '_text') ORDER BY 1;
SELECT * FROM pg_proc WHERE proname IN ('boolin', 'array_recv', 'numerictypmodin') ORDER BY proname;

-- A subquery that runs often enough to read a whole table of the catalog
SELECT count(*) FROM generate_series(1, 1200) AS n WHERE (SELECT attname FROM pg_attribute WHERE attrelid = 'counted'::regclass AND attnum = n % 4) = 'big';
SELECT n, relname, attname FROM (VALUES ('customer'), ('nothing'), ('Order Item')) AS v (n) LEFT JOIN pg_class ON relname = n
  LEFT JOIN pg_attribute ON attrelid = pg_class.oid AND attnum = 1 ORDER BY n;
SELECT relname FROM pg_class WHERE oid IN ('counted'::regclass, 'pg_class'::regclass, 0) OR relname = 'ticket' ORDER BY 1;
SELECT conname, conindid::regclass FROM pg_constraint WHERE conindid IN ('customer_pkey'::regclass, 0) AND conrelid = 'customer'::regclass ORDER BY 1;
SELECT relname FROM pg_class WHERE oid = NULL OR relname IS NULL;

-- A text as an array of names of the catalog, and numbers that are too large for one
SELECT '{23,text}'::text::regtype[], ' {pg_class,NULL} '::varchar::regclass[], '{}'::text::regtype[], '{-1}'::int[]::regtype[], '{25}'::bigint[]::regtype[];
SELECT '23'::text::regtype[];
SELECT 5000000000::bigint::regclass;
SELECT '{25,-1}'::bigint[]::regtype[];
SELECT '{25,-1}'::bigint[] || 'text'::regtype;

-- The sequence of each column, whose names come from rows
CREATE SEQUENCE own_seq OWNED BY counted."Number";
SELECT relname, attname, pg_get_serial_sequence(attrelid::regclass::text, attname), pg_get_serial_sequence(relname, 'id')::regclass::oid = seqrelid
  FROM pg_class c JOIN pg_attribute ON attrelid = c.oid LEFT JOIN pg_sequence ON seqrelid = CASE WHEN attname = 'id'
  THEN pg_get_serial_sequence(attrelid::regclass::text, attname)::regclass END WHERE relname = 'counted' AND attnum > 0 AND NOT attisdropped ORDER BY attnum;
SELECT pg_get_serial_sequence('pg_class', 'oid'), pg_get_serial_sequence('nobody', 'id') IS NULL FROM pg_class WHERE false;
SELECT pg_get_serial_sequence(relname, 'nothing') FROM pg_class WHERE relname = 'counted';
SELECT pg_get_serial_sequence(relname || 'x', 'id') FROM pg_class WHERE relname = 'counted';

-- What else tools ask of sequences, of the user, of settings and of what a database can have beside tables
SELECT * FROM pg_sequences ORDER BY sequencename;
SELECT nextval('ticket'), nextval('ticket'), setval('own_seq', 5, false);
SELECT sequencename, last_value, pg_sequence_last_value(quote_ident(sequencename)::regclass) FROM pg_sequences ORDER BY 1;
SELECT rolname = current_user, rolinherit, rolcanlogin, rolconnlimit, rolpassword, rolvaliduntil, rolconfig FROM pg_roles WHERE oid = 10;
SELECT usename = current_user, passwd, valuntil, useconfig FROM pg_user WHERE usesysid = 10;
SET work_mem = '1GB';
SET statement_timeout = '1.5min';
SET lock_timeout = 1500;
SELECT name, setting, unit, context, boot_val, reset_val, pending_restart FROM pg_settings WHERE name IN ('work_mem', 'statement_timeout',
  'lock_timeout', 'max_index_keys', 'default_transaction_isolation', 'transaction_isolation', 'is_superuser', 'nothing') ORDER BY name;
RESET ALL;
SHOW max_index_keys;
CREATE EXTENSION IF NOT EXISTS plpgsql;
CREATE EXTENSION plpgsql;
CREATE EXTENSION IF NOT EXISTS "plpgsql" WITH SCHEMA pg_catalog VERSION '1.0' CASCADE;
SELECT extname, extversion, nspname, extrelocatable, extconfig, extcondition FROM pg_extension JOIN pg_namespace n ON n.oid = extnamespace WHERE extname = 'plpgsql';
SELECT lanname, lanispl, lanpltrusted, lanacl FROM pg_language ORDER BY oid;
SELECT schemaname, relname, indexrelname FROM pg_stat_user_indexes ORDER BY 2, 3;
SELECT schemaname, relname FROM pg_statio_all_tables WHERE schemaname = 'public' AND relid = 'customer'::regclass;
SELECT * FROM pg_cursors;

-- What the user may do, which is everything. So these only say what isn't there.
SELECT has_table_privilege('customer', 'select, INSERT with grant option'), has_table_privilege(current_user, 'customer', 'SELECT'),
  has_table_privilege('customer'::regclass, 'TRUNCATE'), has_table_privilege(1, 'SELECT'), has_table_privilege('customer', NULL);
SELECT has_schema_privilege('public', 'USAGE, CREATE'), count(*), count(has_schema_privilege(oid, 'USAGE')) FROM pg_namespace
  WHERE nspname IN ('public', 'pg_catalog', 'information_schema');
SELECT has_column_privilege('customer', 'name', 'SELECT'), has_column_privilege('customer'::regclass, 1::smallint, 'UPDATE'),
  has_column_privilege('customer', 99::smallint, 'SELECT'), has_any_column_privilege('customer', 'UPDATE'), has_sequence_privilege('ticket', 'USAGE');
SELECT has_table_privilege('nope', 'SELECT');
SELECT has_table_privilege('customer', 'EAT');
SELECT has_schema_privilege('nope', 'USAGE');
SELECT has_schema_privilege('public', 'SELECT');
SELECT has_column_privilege('customer', 'nope', 'SELECT');
SELECT has_table_privilege('nobody', 'customer', 'SELECT');
SELECT pg_get_partkeydef('customer'::regclass), pg_get_triggerdef(0), pg_get_functiondef(0), pg_is_other_temp_schema(2200),
  row_security_active('customer'::regclass), pg_collation_is_visible(100), pg_collation_is_visible(1), pg_type_is_visible(1);
SELECT pg_encoding_to_char(6), pg_encoding_to_char(0), pg_encoding_to_char(99) = '', oidvectortypes('23 1043 1009'), oidvectortypes('') = '';
-- The words of SQL, of which the JDBC driver asks for those that the standard doesn't have.
SELECT catcode, barelabel, catdesc, baredesc, count(*), string_agg(word, ' ') FROM pg_get_keywords() GROUP BY 1, 2, 3, 4 ORDER BY 1, 2;
SELECT count(*), min(word), max(k.word) FROM pg_catalog.pg_get_keywords() AS k WHERE (quote_ident(k.word) = k.word) = (k.catcode = 'U');
SELECT word, code, pg_typeof(code), pg_typeof(barelabel) FROM pg_get_keywords() AS k (word, code) WHERE word <> ALL ('{abort,absent}'::text[]) LIMIT 2;
SELECT * FROM "pg_get_keywords()";
-- What psql asks about a table beside that. No table is a part of another one here, and nobody can publish one.
SELECT pg_relation_is_publishable('customer') AS own, pg_relation_is_publishable('customer_pkey') AS index,
  pg_relation_is_publishable('pg_class') AS system, pg_relation_is_publishable(1) AS nothing, pg_partition_root('customer') AS root;
SELECT count(*) FROM pg_partition_ancestors('customer') AS a WHERE a.relid IS NOT NULL;
SELECT * FROM pg_partition_ancestors('customer');
SELECT 1 AS one, pg_partition_ancestors('customer');
SELECT pg_partition_ancestors('nope');
SELECT pg_get_function_result(1), pg_get_function_arguments(1), pg_get_function_identity_arguments(1), pg_function_is_visible(1),
  pg_function_is_visible(42), pg_get_statisticsobjdef_columns(1);
SELECT * FROM pg_available_extensions WHERE name = 'plpgsql';
SELECT name, comment FROM pg_available_extensions() WHERE name = 'plpgsql';
-- The columns of a key are in its own order, and not in that of the table.
CREATE TABLE turned (a int, b int, c int, PRIMARY KEY (c, a), UNIQUE (b, a));
SELECT conname, conkey, pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid = 'turned'::regclass AND contype <> 'n' ORDER BY 1;
SELECT indexrelid::regclass::text, indkey FROM pg_index WHERE indrelid = 'turned'::regclass ORDER BY 1;
SELECT constraint_name, column_name, ordinal_position FROM information_schema.key_column_usage WHERE table_name = 'turned' ORDER BY 1, 3;

-- Its types beside others
SELECT max('pg_class'::regclass), pg_typeof(min('int4'::regtype)), max('a'::name), max('a'::"char");
SELECT coalesce('a'::"char", 'b'), 'a'::"char" || 'b', 'a'::"char" = 'a'::text, '1 2'::int2vector::int[];
SELECT ARRAY['ab'::text, 'a'::"char"];
SELECT 'a'::"char" UNION SELECT 'ab'::name;
SELECT array_append('{a,b}'::text[], 'a'::"char");
SELECT '{1,2}'::int[]::int2vector;
