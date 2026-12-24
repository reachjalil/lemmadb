-- Advisory locks in one session. tests/random_schedules.py has them in several.
CREATE TABLE t (id int PRIMARY KEY, v int);
INSERT INTO t SELECT n, n * 10 FROM generate_series(1, 5) n;

-- What each function gives. Those that have nothing to say give an empty text, which is no NULL.
SELECT pg_advisory_lock(1);
SELECT pg_try_advisory_lock(1);
SELECT pg_advisory_unlock(1);
SELECT pg_advisory_unlock_all();
SELECT pg_advisory_xact_lock(1);
SELECT pg_try_advisory_xact_lock(1);
SELECT pg_advisory_lock(1) IS NULL, pg_advisory_lock(1) IS NOT NULL, pg_advisory_lock(1)::text = '';
SELECT pg_advisory_unlock_all();

-- A lock is held until it is given back as often as it was taken.
SELECT pg_advisory_lock(7);
SELECT pg_try_advisory_lock(7);
SELECT pg_advisory_unlock(7);
SELECT pg_advisory_unlock(7);
SELECT pg_advisory_unlock(7);
SELECT pg_try_advisory_lock(7), pg_try_advisory_lock(8), pg_try_advisory_lock(8);
SELECT pg_advisory_unlock_all();
SELECT pg_advisory_unlock(7), pg_advisory_unlock(8);

-- A session keeps its own over COMMIT, ROLLBACK and an error, and those of a transaction end with it.
BEGIN;
SELECT pg_try_advisory_lock(1), pg_try_advisory_xact_lock(2);
SELECT pg_advisory_unlock(2);
COMMIT;
SELECT pg_advisory_unlock(1), pg_advisory_unlock(2);
BEGIN;
SELECT pg_try_advisory_lock(1);
SELECT pg_advisory_lock(2);
ROLLBACK;
SELECT pg_advisory_unlock(1), pg_advisory_unlock(2);
SELECT pg_try_advisory_lock(id), 1 / (3 - id) FROM t;
SELECT pg_advisory_unlock(1), pg_advisory_unlock(2), pg_advisory_unlock(3), pg_advisory_unlock(4);
SELECT pg_advisory_lock(id), 1 / (3 - id) FROM t;
SELECT pg_advisory_unlock(1), pg_advisory_unlock(2), pg_advisory_unlock(3), pg_advisory_unlock(4);

-- Both sorts of the same number are counted apart.
BEGIN;
SELECT pg_try_advisory_xact_lock(5), pg_try_advisory_lock(5), pg_try_advisory_xact_lock(5);
SELECT pg_advisory_unlock(5), pg_advisory_unlock(5);
SELECT pg_advisory_unlock_all();
COMMIT;

-- Beside savepoints
BEGIN;
SELECT pg_advisory_xact_lock(1);
SAVEPOINT a;
SELECT pg_advisory_xact_lock(1), pg_advisory_xact_lock(2), pg_advisory_lock(3);
ROLLBACK TO a;
SELECT pg_advisory_unlock(1), pg_advisory_unlock(2), pg_advisory_unlock(3);
SELECT pg_advisory_lock(4), 1 / (id - 1) FROM t;
ROLLBACK TO a;
SELECT pg_advisory_unlock(4);
SELECT pg_try_advisory_lock(5), 1 / (id - 1) FROM t;
ROLLBACK TO a;
RELEASE a;
SELECT pg_advisory_unlock(5);
COMMIT;

-- DISCARD ALL gives all back.
SELECT pg_advisory_lock(1), pg_advisory_lock(2);
RESET ALL;
DEALLOCATE ALL;
SELECT pg_advisory_unlock(1);
DISCARD ALL;
SELECT pg_advisory_unlock(2);

-- Each row has its lock, and a row that isn't in the answer has none.
SELECT pg_try_advisory_lock(id) FROM t WHERE id > 1 LIMIT 2;
SELECT id, pg_advisory_unlock(id) FROM t;
SELECT id, pg_advisory_lock(id) FROM t WHERE v < 30;
SELECT id, pg_advisory_unlock(id) FROM t;
SELECT pg_advisory_lock(id) FROM (SELECT id FROM t ORDER BY id DESC LIMIT 2) x;
SELECT id, pg_advisory_unlock(id) FROM t;
SELECT pg_try_advisory_lock(id) FROM t LIMIT 1 OFFSET 1;
SELECT id, pg_advisory_unlock(id) FROM t;
SELECT pg_advisory_lock(1) FROM t;
SELECT pg_advisory_unlock(1) FROM generate_series(1, 6);
SELECT pg_try_advisory_lock(count(*)) FROM t;
SELECT pg_advisory_unlock(5);
SELECT pg_advisory_lock(1) FROM t WHERE false;
SELECT pg_advisory_unlock(1);

-- What isn't worked out takes none.
SELECT CASE WHEN id = 1 THEN pg_try_advisory_lock(id) END, id = 2 AND pg_try_advisory_lock(id),
    coalesce(id > 0, pg_try_advisory_lock(id)) FROM t WHERE id < 4;
SELECT id, pg_advisory_unlock(id) FROM t;
SELECT coalesce(pg_advisory_lock(1), pg_advisory_lock(2)), CASE WHEN true THEN 'a' ELSE pg_advisory_lock(3)::text END;
SELECT id, pg_advisory_unlock(id) FROM t;
PREPARE p AS SELECT pg_advisory_lock($1), pg_advisory_lock($2::int);
SELECT pg_advisory_unlock(1);
EXECUTE p(1, 2);
EXECUTE p(NULL, 2);
EXECUTE p('x', 2);
SELECT id, pg_advisory_unlock(id) FROM t;
SELECT id, pg_advisory_unlock(id) FROM t WHERE id < 4;
DEALLOCATE p;

-- NULL is no number, and takes nothing.
SELECT pg_advisory_lock(NULL) IS NULL, pg_advisory_xact_lock(NULL) IS NULL;
SELECT pg_try_advisory_lock(NULL), pg_try_advisory_xact_lock(NULL), pg_advisory_unlock(NULL);

-- Arguments
SELECT pg_advisory_lock('12'), pg_advisory_lock(-1), pg_advisory_lock(3::smallint), pg_advisory_lock(9223372036854775807);
SELECT pg_advisory_unlock(12), pg_advisory_unlock(-1), pg_advisory_unlock(3), pg_advisory_unlock(9223372036854775807);
SELECT pg_advisory_lock('x');
SELECT pg_advisory_lock(1.5);
SELECT pg_advisory_lock(true);
SELECT pg_advisory_lock();
SELECT pg_advisory_lock(1, 2, 3);
SELECT pg_advisory_unlock('12'::text);
SELECT pg_advisory_unlock_all(1);
SELECT pg_try_advisory_lock(DATE '2024-01-01');

-- `void` is no type to work with.
SELECT pg_advisory_lock(1)::text, pg_advisory_lock(1)::varchar(3), pg_advisory_lock(1) || 'x', concat(pg_advisory_lock(1), 'x');
SELECT pg_advisory_lock(1)::int;
SELECT pg_advisory_lock(1) = pg_advisory_lock(1);
SELECT pg_advisory_lock(1) = '';
SELECT pg_advisory_lock(1) = 1;
SELECT pg_advisory_lock(1) IS DISTINCT FROM pg_advisory_lock(1);
SELECT pg_advisory_lock(1) IN (pg_advisory_lock(1));
SELECT pg_advisory_lock(1) LIKE 'x';
SELECT - pg_advisory_lock(1);
SELECT pg_advisory_lock(1) AND true;
SELECT length(pg_advisory_lock(1));
SELECT ARRAY[pg_advisory_lock(1)];
SELECT greatest(pg_advisory_lock(1), pg_advisory_lock(2));
SELECT CASE WHEN true THEN pg_advisory_lock(1) ELSE 1 END;
SELECT (pg_advisory_lock(1))[1];
SELECT pg_advisory_unlock_all();

-- The numbers of texts, by which many programs name their locks
SELECT hashtext(''), hashtext('a'), hashtext('abc'), hashtext('é'), hashtext(NULL);
SELECT n, hashtext(repeat('ab c', n) || n) FROM generate_series(0, 12) n;
SELECT hashtext('a'::varchar), hashtext('a'::char(3)), hashtext('a  '::text), hashtext('a'::name), hashtext('schema_migrations');
SELECT hashtext(1);
SELECT hashtext('a', 'b');
BEGIN;
SELECT pg_advisory_xact_lock(hashtext('schema_migrations'));
SELECT pg_try_advisory_xact_lock(hashtext('schema_migrations')), pg_advisory_unlock(hashtext('schema_migrations'));
COMMIT;

DROP TABLE t;
