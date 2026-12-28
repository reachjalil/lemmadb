SELECT t.oid, t.typname, t.typrelid, c.reltype FROM pg_type t JOIN pg_class c ON t.typrelid=c.oid WHERE t.oid IN (71,75,81,83) ORDER BY 1;
SELECT t.typname, a.attname, a.atttypid::regtype::text FROM pg_type t JOIN pg_attribute a ON t.typrelid=a.attrelid WHERE t.typname='pg_class' AND a.attnum>0 ORDER BY a.attnum;
