-- Membership paths can carry privileges and SET independently.
GRANT USAGE ON SCHEMA public TO PUBLIC;
CREATE ROLE editors NOLOGIN;
CREATE ROLE staff;
CREATE ROLE contributor;
CREATE ROLE observer;
CREATE TABLE articles(id int PRIMARY KEY, title text);
CREATE TABLE drafts(id int PRIMARY KEY, title text);
GRANT editors TO staff;
GRANT staff TO contributor;
GRANT editors TO observer WITH INHERIT FALSE, SET TRUE;
GRANT contributor TO editors;
GRANT editors TO editors;
GRANT missing TO staff;
GRANT staff TO missing;
SELECT roleid::regrole, member::regrole, admin_option, inherit_option, set_option
  FROM pg_auth_members WHERE roleid IN ('editors'::regrole, 'staff'::regrole)
  ORDER BY roleid::regrole::text, member::regrole::text;
SELECT pg_has_role('contributor', 'editors', 'MEMBER'), pg_has_role('contributor', 'editors', 'USAGE'),
       pg_has_role('observer', 'editors', 'USAGE'), pg_has_role('observer', 'editors', 'SET');
GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE articles, drafts TO editors;
SELECT has_table_privilege('contributor', 'articles', 'INSERT'),
       has_column_privilege('contributor', 'articles', 'title', 'UPDATE'),
       has_table_privilege('observer', 'articles', 'SELECT'),
       has_table_privilege('observer', 'articles', 'DELETE');
SET ROLE observer;
SELECT * FROM articles;
INSERT INTO articles VALUES (8, 'hidden');
RESET ROLE;
GRANT editors TO observer WITH INHERIT TRUE, SET FALSE;
SELECT pg_has_role('observer', 'editors', 'SET'), pg_has_role('observer', 'editors', 'USAGE');
PREPARE revise(int) AS UPDATE articles SET title = 'new' WHERE id = $1 RETURNING *;
SET ROLE contributor;
SELECT pg_has_role('editors', 'USAGE'), current_user;
INSERT INTO articles VALUES (1,'a') RETURNING *;
EXECUTE revise(1);
SELECT * FROM articles FOR UPDATE;
INSERT INTO articles VALUES (1, 'b') ON CONFLICT (id) DO UPDATE SET title = excluded.title RETURNING *;
INSERT INTO drafts SELECT * FROM articles;
UPDATE drafts SET title = articles.title FROM articles WHERE drafts.id = articles.id RETURNING drafts.id;
DELETE FROM articles WHERE id = 1 RETURNING *;
TRUNCATE drafts;
RESET ROLE;
BEGIN;
REVOKE staff FROM contributor;
SET LOCAL ROLE contributor;
EXECUTE revise(1);
ROLLBACK;
SET ROLE contributor;
EXECUTE revise(1);
RESET ROLE;
GRANT TRUNCATE ON drafts TO editors;
SET ROLE contributor;
TRUNCATE drafts;
RESET ROLE;
REVOKE UPDATE, DELETE ON articles FROM editors;
SET ROLE contributor;
EXECUTE revise(1);
DELETE FROM articles;
SELECT * FROM articles FOR SHARE;
RESET ROLE;
DEALLOCATE revise;
REVOKE editors FROM staff, observer;
REVOKE SELECT, INSERT, UPDATE, DELETE, TRUNCATE ON articles, drafts FROM editors;
DROP ROLE editors, staff, contributor, observer;

-- A write need not read a column of its target.
CREATE ROLE writer;
GRANT INSERT, UPDATE, DELETE ON articles TO writer;
SET ROLE writer;
INSERT INTO articles VALUES (2,'c') RETURNING id;
INSERT INTO articles VALUES (2,'c') RETURNING 1;
INSERT INTO articles VALUES (3,'d');
SELECT * FROM articles;
UPDATE articles SET title = 'blind';
UPDATE articles SET title = 'blocked' WHERE id = 3;
UPDATE articles SET title = title;
UPDATE articles SET title = 'blocked' FROM drafts;
DELETE FROM articles WHERE id = 3;
DELETE FROM articles RETURNING title;
DELETE FROM articles;
RESET ROLE;
GRANT SELECT ON articles TO writer;
REVOKE INSERT ON articles FROM writer;
SET ROLE writer;
INSERT INTO articles VALUES (4,'denied');
SELECT * FROM articles;
RESET ROLE;
BEGIN;
GRANT INSERT ON articles TO writer;
SET LOCAL ROLE writer;
INSERT INTO articles VALUES (5,'rolled back');
ROLLBACK;
SELECT has_table_privilege('writer', 'articles', 'INSERT');
DROP TABLE articles, drafts;
DROP ROLE writer;

-- Membership defaults, alternative paths and automatic cleanup.
CREATE ROLE team;
CREATE ROLE branch_a;
CREATE ROLE branch_b;
CREATE ROLE worker NOINHERIT;
GRANT team TO branch_a, branch_b;
GRANT branch_a TO worker;
SELECT rolinherit FROM pg_roles WHERE rolname = 'worker';
SELECT pg_has_role('worker','team','MEMBER'), pg_has_role('worker','team','USAGE'), pg_has_role('worker','team','SET');
GRANT branch_b TO worker WITH INHERIT TRUE;
GRANT branch_b TO worker;
SELECT pg_has_role('worker','team','USAGE');
REVOKE INHERIT OPTION FOR branch_b FROM worker;
REVOKE SET OPTION FOR branch_a FROM worker;
SELECT pg_has_role('worker','team','USAGE'), pg_has_role('worker','team','SET');
DROP ROLE branch_b;
SELECT pg_has_role('worker','team','MEMBER'), pg_has_role('worker','team','SET');
REVOKE branch_a FROM worker;
REVOKE branch_a FROM worker;
SELECT pg_has_role('worker','team','MEMBER');
DROP ROLE worker, branch_a, team;

-- Generated identity values do not require a grant on a serial sequence.
CREATE ROLE loader;
CREATE ROLE ingest;
GRANT ingest TO loader;
CREATE TABLE numbered(id serial PRIMARY KEY, label text);
CREATE TABLE identified(id int GENERATED ALWAYS AS IDENTITY, label text);
GRANT INSERT, TRUNCATE ON numbered, identified TO ingest;
SELECT pg_has_role('loader'::regrole, 'ingest'::regrole, 'USAGE'),
       has_table_privilege('loader'::regrole, 'numbered'::regclass, 'INSERT');
SELECT pg_has_role(1::oid, 'ingest', 'MEMBER'), has_table_privilege(1::oid, 'numbered', 'TRUNCATE');
SET ROLE loader;
INSERT INTO numbered(label) VALUES ('denied');
INSERT INTO identified(label) VALUES ('ok');
INSERT INTO numbered VALUES (3,'ok') ON CONFLICT DO NOTHING;
INSERT INTO numbered VALUES (3,'blocked') ON CONFLICT(id) DO NOTHING;
TRUNCATE numbered RESTART IDENTITY;
TRUNCATE identified RESTART IDENTITY;
RESET ROLE;
SELECT * FROM numbered;
SELECT * FROM identified;
DROP TABLE numbered, identified;
DROP ROLE loader, ingest;

-- CREATE ROLE rejects repeated attributes. GRANT takes the last setting.
CREATE ROLE duplicate_roles NOINHERIT INHERIT;
CREATE ROLE duplicate_roles NOLOGIN NOLOGIN;
CREATE ROLE writers;
CREATE ROLE team_member;
GRANT writers TO team_member WITH INHERIT TRUE, INHERIT FALSE, SET FALSE;
SELECT pg_has_role('team_member','writers','USAGE'), pg_has_role('team_member','writers','SET');
CREATE TABLE logs(id int PRIMARY KEY);
GRANT ALL PRIVILEGES ON TABLE logs TO writers;
GRANT writers TO team_member WITH INHERIT TRUE;
SELECT has_table_privilege('team_member','logs','SELECT'), has_table_privilege('team_member','logs','TRUNCATE'),
       has_table_privilege('team_member','logs','MAINTAIN'), has_table_privilege('team_member','logs','UPDATE WITH GRANT OPTION');
ALTER TABLE logs RENAME TO log_entries;
SET ROLE team_member;
INSERT INTO log_entries VALUES (7);
SELECT * FROM log_entries;
RESET ROLE;
REVOKE ALL ON log_entries FROM writers;
DROP TABLE log_entries;
DROP ROLE writers, team_member;
