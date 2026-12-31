CREATE SCHEMA more;
CREATE ROLE author_role;
CREATE FUNCTION public.increment(n int) RETURNS int LANGUAGE SQL IMMUTABLE AS 'SELECT n + 1';
CREATE FUNCTION more.increment(int) RETURNS int LANGUAGE plpgsql AS 'BEGIN RETURN $1 + 2; END';
ALTER FUNCTION more.increment(int) OWNER TO author_role;
SELECT n.nspname,p.proname,p.proowner::regrole,p.proargnames,p.proisstrict,p.provolatile,p.prosrc,pg_function_is_visible(p.oid) AS visible
FROM pg_proc p JOIN pg_namespace n ON p.pronamespace=n.oid WHERE p.proname='increment' ORDER BY 1;
SELECT routine_schema,routine_type,data_type,type_udt_name,dtd_identifier,routine_body,external_language,parameter_style,is_deterministic,sql_data_access,is_null_call,security_type
FROM information_schema.routines WHERE routine_name='increment' ORDER BY 1;
SET search_path=more,public;
SELECT n.nspname,pg_function_is_visible(p.oid) AS visible FROM pg_proc p JOIN pg_namespace n ON p.pronamespace=n.oid WHERE p.proname='increment' ORDER BY 1;
SELECT increment(1);
DROP ROLE author_role;
DROP FUNCTION increment(int);
DROP ROLE author_role;
SELECT increment(1);
DROP FUNCTION increment(int);
DROP SCHEMA more;
RESET search_path;
