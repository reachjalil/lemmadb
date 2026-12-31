#!/usr/bin/env python3
"""Check table locks between SQL clients, then restart with committed and unfinished transactions.

usage: session_recovery.py [--program PATH] [--bin FOLDER]

Use fresh databases with normal disk synchronization. A process crash leaves the operating system running.
The separate power tests cover loss of unflushed writes.
"""
import argparse
import struct
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from itertools import compress, product
from threading import Barrier

from servers import LemmaDB, Postgres, lemmadb_program

MODES = ("ACCESS SHARE", "ROW SHARE", "ROW EXCLUSIVE", "SHARE UPDATE EXCLUSIVE",
         "SHARE", "SHARE ROW EXCLUSIVE", "EXCLUSIVE", "ACCESS EXCLUSIVE")


def result(answer):
    if answer.error:
        return answer.outcome, answer.error["M"]
    return answer.tag, answer.rows


def pairs(server):
    """Each direction matters, including which statement asked first."""
    locks = [f"LOCK TABLE account IN {mode} MODE NOWAIT" for mode in MODES]
    actions = ["SELECT * FROM account", "SELECT * FROM account FOR UPDATE",
               "INSERT INTO account VALUES (2, 0)", "UPDATE account SET balance = 1", "DELETE FROM account"]
    with closing(server.connect()) as first, closing(server.connect()) as second:
        second.rows("SET lock_timeout = '50ms'")
        for held in locks + actions:
            first.rows("BEGIN")
            first.rows(held)
            for wanted in locks + (actions if held in locks else []):
                second.rows("BEGIN")
                answer, = second.ask(wanted)
                yield (held, wanted), result(answer)
                second.rows("ROLLBACK")
            first.rows("ROLLBACK")


def definitions(server):
    """Table locks and schema changes, in both orders."""
    with closing(server.connect()) as first, closing(server.connect()) as second:
        first.rows("CREATE TABLE items(id int PRIMARY KEY, v int); INSERT INTO items VALUES (1,0); "
                   "CREATE INDEX existing ON items(v)")
        second.rows("SET lock_timeout = '50ms'")
        changes = ["CREATE INDEX extra ON items(v)", "REINDEX INDEX existing",
                   "ALTER TABLE items ADD k int", "DROP INDEX existing", "TRUNCATE items", "DROP TABLE items"]
        for change in changes:
            statements = [f"LOCK TABLE items IN {mode} MODE" for mode in MODES]
            statements.extend(["SELECT * FROM items", "SELECT * FROM items FOR UPDATE"])
            for statement in statements:
                for held, wanted in [(statement, change), (change, statement)]:
                    first.rows("BEGIN; " + held)
                    second.rows("BEGIN")
                    yield (held, wanted), result(second.ask(wanted)[0])
                    second.rows("ROLLBACK")
                    first.rows("ROLLBACK")

        first.rows("BEGIN; SELECT * FROM items")
        yield "standalone drop behind a read", result(second.ask("DROP INDEX existing")[0])
        first.rows("ROLLBACK")

        # A surviving SHARE lock must still stop a writer after an index build
        # replaces the storage for the table, even across multiple rebuilds.
        first.rows("BEGIN; LOCK items IN SHARE MODE")
        for change in [changes[0], changes[1]]:
            second.rows("BEGIN")
            answer = second.ask(change)[0]
            yield ("build with SHARE", change), result(answer)
            second.rows("COMMIT" if not answer.error else "ROLLBACK")
            yield ("write after", change), result(second.ask("UPDATE items SET v = 1")[0])
        first.rows("COMMIT")
        yield "write after lock release", result(second.ask("UPDATE items SET v = 2 RETURNING v")[0])


def locked_index_rows(server):
    """A row lock must protect the same logical row across index builds, even with a gap in row IDs."""
    with closing(server.connect()) as a, closing(server.connect()) as b:
        a.rows("CREATE TABLE stock(id int PRIMARY KEY, v int); INSERT INTO stock VALUES (1,1),(2,2),(3,3); "
               "DELETE FROM stock WHERE id = 1")
        b.rows("SET lock_timeout = '50ms'")
        a.rows("BEGIN; SELECT * FROM stock WHERE id = 2 FOR UPDATE")
        for column in ("v", "id"):
            b.rows("BEGIN")
            answer = b.ask(f"CREATE INDEX by_{column} ON stock({column})")[0]
            yield ("build over row lock", column), result(answer)
            b.rows("COMMIT" if not answer.error else "ROLLBACK")
            for sql in ["UPDATE stock SET v = v + 1 WHERE id = 2", "DELETE FROM stock WHERE id = 2",
                        "SELECT * FROM stock WHERE id = 2 FOR UPDATE NOWAIT",
                        "SELECT * FROM stock ORDER BY id FOR UPDATE SKIP LOCKED",
                        "UPDATE stock SET v = v + 1 WHERE id = 3 RETURNING id"]:
                yield (column, sql), result(b.ask(sql)[0])
        a.rows("COMMIT")
        yield "write after row lock", result(b.ask("UPDATE stock SET v = 7 WHERE id = 2 RETURNING v")[0])


def index_savepoints(server):
    """An index build can roll back. So can the row lock that preceded it."""
    with closing(server.connect()) as a, closing(server.connect()) as b:
        a.rows("CREATE TABLE goods(id int PRIMARY KEY, v int); INSERT INTO goods VALUES (1,3),(2,4)")
        b.rows("SET lock_timeout = '50ms'")
        modes = ("KEY SHARE", "SHARE", "NO KEY UPDATE", "UPDATE")
        actions = [f"SELECT * FROM goods WHERE id = 1 FOR {mode} NOWAIT" for mode in modes]
        actions += ["UPDATE goods SET v = v + 1 WHERE id = 1", "UPDATE goods SET id = 3 WHERE id = 1",
                    "DELETE FROM goods WHERE id = 1"]
        for i, mode in enumerate(modes):
            a.rows(f"BEGIN; SAVEPOINT s; SELECT * FROM goods WHERE id = 1 FOR {mode}")
            b.rows("BEGIN; SAVEPOINT s; CREATE INDEX tmp ON goods(v); ROLLBACK TO s; "
                   f"CREATE INDEX i{i} ON goods(v); CREATE INDEX j{i} ON goods(id); COMMIT")
            for sql in actions:
                b.rows("BEGIN")
                yield (mode, sql), result(b.ask(sql)[0])
                b.rows("ROLLBACK")
            a.rows("ROLLBACK TO s")
            sql = "UPDATE goods SET v = v + 1 WHERE id = 1 RETURNING v"
            yield (mode, "after savepoint"), result(b.ask(sql)[0])
            a.rows("COMMIT")


def release(server):
    """A savepoint releases the upgrade. The earlier read survives it and a log rewrite."""
    with closing(server.connect()) as a, closing(server.connect()) as b:
        a.rows("PREPARE read_account AS SELECT * FROM account")
        a.rows("BEGIN; EXECUTE read_account")
        b.rows("VACUUM")
        b.rows("BEGIN")
        yield "read before vacuum", result(b.ask("LOCK account NOWAIT")[0])
        b.rows("ROLLBACK")
        a.rows("SAVEPOINT s; LOCK account")
        b.rows("SET lock_timeout = '50ms'")
        yield "prepared read timeout", result(b.ask("SELECT * FROM account WHERE id = $1", ["1"])[0])
        b.rows("SET lock_timeout = '5s'")
        b.send("UPDATE account SET balance = 4")
        if b.answered(0.05):
            raise AssertionError(f"{server.name} let an update past ACCESS EXCLUSIVE")
        a.rows("ROLLBACK TO s")
        yield "update after rollback", result(b.answers()[0])
        b.rows("BEGIN")
        yield "read before savepoint", result(b.ask("LOCK account NOWAIT")[0])
        b.rows("ROLLBACK")
        a.rows("COMMIT")
        b.rows("BEGIN; LOCK account NOWAIT; COMMIT")
        a.rows("BEGIN; LOCK account; UPDATE account SET balance = 9")
        b.send("SELECT * FROM account")
        if b.answered(0.05):
            raise AssertionError(f"{server.name} returned a read before commit")
        a.rows("COMMIT")
        yield "read after commit", result(b.answers()[0])
        a.rows("BEGIN; LOCK account")
        b.send("SELECT * FROM account")
        if b.answered(0.05):
            raise AssertionError(f"{server.name} let a read past ACCESS EXCLUSIVE")
        a.close()
        yield "read after disconnect", result(b.answers()[0])


def related(server):
    with closing(server.connect()) as a, closing(server.connect()) as b:
        a.rows("CREATE TABLE events (id int) PARTITION BY RANGE (id)")
        a.rows("CREATE TABLE early PARTITION OF events FOR VALUES FROM (0) TO (10)")
        a.rows("CREATE VIEW visible AS SELECT * FROM account")
        a.rows("CREATE VIEW nested AS SELECT * FROM visible")
        b.rows("SET lock_timeout = '50ms'")
        for held, target in [("events", "early"), ("ONLY events", "early"), ("events *", "early"),
                             ("nested", "account"), ("account, early", "early")]:
            a.rows(f"BEGIN; LOCK {held}")
            b.rows("BEGIN")
            yield (held, target), result(b.ask(f"LOCK {target} IN ACCESS SHARE MODE NOWAIT")[0])
            b.rows("ROLLBACK")
            a.rows("ROLLBACK")
        a.rows("BEGIN; LOCK account IN SHARE MODE; SAVEPOINT s; LOCK account")
        b.rows("BEGIN")
        yield "upgraded lock", result(b.ask("LOCK account IN ROW SHARE MODE NOWAIT")[0])
        b.rows("ROLLBACK")
        a.rows("ROLLBACK TO s")
        b.rows("BEGIN; LOCK account IN ROW SHARE MODE NOWAIT")
        yield "original lock", result(b.ask("LOCK account IN ROW EXCLUSIVE MODE NOWAIT")[0])
        b.rows("ROLLBACK")
        a.rows("COMMIT")


def changed_rows(server):
    """A locking read can find the old row, the new one, no row or a serialization failure."""
    with closing(server.connect()) as writer, closing(server.connect()) as reader:
        writer.rows("CREATE TABLE jobs (id int PRIMARY KEY, v int)")
        changes = ("DELETE FROM jobs", "DELETE FROM jobs; INSERT INTO jobs VALUES (1, 5)",
                   "UPDATE jobs SET id = 2", "UPDATE jobs SET v = 5",
                   "UPDATE jobs SET id = 2; UPDATE jobs SET id = 1",
                   "UPDATE jobs SET v = 5; UPDATE jobs SET id = 2; UPDATE jobs SET id = 1",
                   "BEGIN; UPDATE jobs SET v = 5; SAVEPOINT s; UPDATE jobs SET id = 2; ROLLBACK TO s; COMMIT",
                   "BEGIN; UPDATE jobs SET id = 2; COMMIT; UPDATE jobs SET id = 1")
        for level in ("READ COMMITTED", "REPEATABLE READ"):
            for change in changes:
                writer.rows("DELETE FROM jobs; INSERT INTO jobs VALUES (1, 0)")
                reader.rows(f"BEGIN ISOLATION LEVEL {level}; SELECT * FROM jobs")
                writer.rows(change)
                for mode in ("KEY SHARE", "SHARE", "NO KEY UPDATE", "UPDATE"):
                    for wait in ("", "NOWAIT", "SKIP LOCKED"):
                        reader.rows("SAVEPOINT before_lock")
                        sql = f"SELECT * FROM jobs WHERE id = 1 FOR {mode} {wait}"
                        yield (level, change, mode, wait), result(reader.ask(sql)[0])
                        reader.rows("ROLLBACK TO before_lock; RELEASE before_lock")
                reader.rows("ROLLBACK")


def updated_twice(server):
    """A key-share reader can pass the first version but block on its successor."""
    with closing(server.connect()) as writer, closing(server.connect()) as reader:
        writer.rows("CREATE TABLE queue(id int PRIMARY KEY, v int); INSERT INTO queue VALUES (1, 0)")
        reader.rows("SET lock_timeout = '50ms'")
        edit = "UPDATE queue SET v = 1"
        remove = "DELETE FROM queue"
        take = "SELECT * FROM queue FOR UPDATE"
        move = "UPDATE queue SET id = 2"
        for changes in [[remove], [edit], [edit, remove], [edit, move], [edit, take], [take, edit, remove],
                        [move, remove], ["SAVEPOINT s", edit, "ROLLBACK TO s", remove]]:
            writer.rows("BEGIN; " + "; ".join(changes))
            for mode in ("KEY SHARE", "SHARE"):
                for wait in ("NOWAIT", "SKIP LOCKED"):
                    sql = f"SELECT * FROM queue FOR {mode} {wait}"
                    yield (tuple(changes), mode, wait), result(reader.ask(sql)[0])
            writer.rows("ROLLBACK")


def table_privileges(server):
    """Compare every subset of five rights through two levels of membership."""
    rights = ["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE"]
    writes = [
        "SELECT * FROM grant_items", "SELECT * FROM grant_items FOR UPDATE", "SELECT * FROM grant_items FOR SHARE",
        "INSERT INTO grant_items VALUES (2,3)", "INSERT INTO grant_items VALUES (2,3) RETURNING id",
        "INSERT INTO grant_items VALUES (2,3) RETURNING 7", "INSERT INTO grant_items VALUES (1,2) ON CONFLICT DO NOTHING",
        "INSERT INTO grant_items VALUES (1,1) ON CONFLICT (id) DO UPDATE SET n=excluded.n",
        "UPDATE grant_items SET n=4", "UPDATE grant_items SET n=4 WHERE id=1", "UPDATE grant_items SET n=n+1",
        "UPDATE grant_items SET n=4 RETURNING 1", "UPDATE grant_items SET n=4 RETURNING n",
        "DELETE FROM grant_items", "DELETE FROM grant_items WHERE id=1", "DELETE FROM grant_items RETURNING n",
        "DELETE FROM grant_items RETURNING 1", "TRUNCATE grant_items",
    ]
    with closing(server.connect()) as client:
        client.rows("CREATE TABLE grant_items(id int PRIMARY KEY, n int); INSERT INTO grant_items VALUES (1,1); "
                    "CREATE ROLE lead; CREATE ROLE assistants; CREATE ROLE clerk; "
                    "GRANT lead TO assistants; GRANT assistants TO clerk")
        for choices in product([False, True], repeat=len(rights)):
            picked = ", ".join(compress(rights, choices))
            client.rows("REVOKE ALL ON grant_items FROM lead")
            if picked:
                client.rows(f"GRANT {picked} ON grant_items TO lead")
            client.rows("SET ROLE clerk")
            for sql in writes:
                client.rows("BEGIN")
                yield ("rights", picked, sql), result(client.ask(sql)[0])
                client.rows("ROLLBACK")
            client.rows("RESET ROLE")
        for inherit1, set1, inherit2, set2 in product(["TRUE", "FALSE"], repeat=4):
            client.rows(f"GRANT lead TO assistants WITH INHERIT {inherit1}, SET {set1}; "
                        f"GRANT assistants TO clerk WITH INHERIT {inherit2}, SET {set2}")
            for mode in ["MEMBER", "SET", "USAGE"]:
                sql = f"SELECT pg_has_role('clerk','lead','{mode}')"
                yield (inherit1, set1, inherit2, set2, mode), result(client.ask(sql)[0])


def login_privileges(server):
    """Connect as the member. Check the login's own rights after each role change."""
    with closing(server.connect()) as owner:
        owner.rows("GRANT USAGE ON SCHEMA public TO PUBLIC; CREATE ROLE note_readers; CREATE ROLE no_access; "
                   "CREATE ROLE member_login LOGIN NOINHERIT; CREATE TABLE notes(id int,body text); "
                   "INSERT INTO notes VALUES (1,'kept'); GRANT SELECT(id) ON notes TO note_readers; "
                   "GRANT note_readers TO member_login")
        membership = ("SELECT pg_has_role('note_readers','MEMBER'),pg_has_role('note_readers','USAGE'),"
                      "pg_has_role('note_readers','SET')")
        with closing(server.connect(user="member_login")) as member:
            for step, sql in enumerate([
                "SELECT current_user,session_user,current_role",
                "SELECT rolcanlogin,rolinherit FROM pg_roles WHERE rolname=current_user",
                "SELECT has_table_privilege('notes','SELECT'), has_column_privilege('notes','id','SELECT')",
                "SELECT id FROM notes", "SET ROLE note_readers", "SELECT current_user,session_user",
                "SELECT id FROM notes", "SELECT body FROM notes", "RESET ROLE", "SELECT id FROM notes",
                "SET ROLE no_access", "SET ROLE postgres", "RESET ROLE", "BEGIN", "SET LOCAL ROLE note_readers",
                "SELECT id FROM notes", "ROLLBACK", "SELECT id FROM notes", "SET ROLE member_login",
                "DISCARD ALL", "SELECT body FROM notes", membership,
            ]):
                yield ("login", step, sql), result(member.ask(sql)[0])

            owner.rows("GRANT note_readers TO member_login WITH INHERIT TRUE, SET FALSE")
            for step, sql in enumerate([
                "SELECT id FROM notes", "SET ROLE note_readers", "RESET ROLE", "SELECT body FROM notes",
                "SELECT has_column_privilege('member_login','notes','id','SELECT')", membership,
            ]):
                yield ("inherit", step, sql), result(member.ask(sql)[0])

            for sql in ("PREPARE all_notes AS SELECT body FROM notes", "EXECUTE all_notes",
                        "PREPARE erase_notes AS DELETE FROM notes", "EXECUTE erase_notes"):
                yield ("prepare", sql), result(member.ask(sql)[0])
            owner.rows("CREATE SEQUENCE note_ids")
            for action, direction in [("GRANT", "TO"), ("REVOKE", "FROM")]:
                owner.rows(f"{action} SELECT(body) ON notes {direction} PUBLIC; "
                           f"{action} USAGE ON SEQUENCE note_ids {direction} PUBLIC")
                for sql in ("EXECUTE all_notes", "SELECT id,body FROM notes", "SELECT nextval('note_ids')",
                            "SELECT has_column_privilege('notes','body','SELECT')",
                            "SELECT has_sequence_privilege('note_ids','USAGE')", "SELECT id FROM notes"):
                    yield ("public", action, sql), result(member.ask(sql)[0])


def scoped_privileges(server):
    """Combine independent rights, revoke them under prepared queries and restart."""
    rights = ["SELECT(id)", "SELECT(n)", "INSERT(id)", "INSERT(n)", "UPDATE(id)", "UPDATE(n)"]
    queries = [
        "SELECT * FROM parts", "SELECT count(*) FROM parts", "SELECT id FROM parts",
        "SELECT id FROM parts WHERE n=1", "SELECT id FROM parts FOR SHARE",
        "SELECT n FROM parts ORDER BY id", "INSERT INTO parts(id) VALUES (2)",
        "INSERT INTO parts VALUES(2,3) RETURNING id", "INSERT INTO parts DEFAULT VALUES",
        "INSERT INTO parts VALUES (1,3) ON CONFLICT (id) DO UPDATE SET n=excluded.n",
        "UPDATE parts SET n=2", "UPDATE parts SET n=n+1 WHERE id=1",
        "UPDATE parts SET id=2 RETURNING n", "DELETE FROM parts",
    ]
    with closing(server.connect()) as a, closing(server.connect()) as b:
        a.rows("CREATE TABLE parts(id int PRIMARY KEY, n int); INSERT INTO parts VALUES (1,1); "
               "CREATE SEQUENCE serial_number; CREATE ROLE staff; CREATE USER operator_role; "
               "GRANT staff TO operator_role")
        b.rows("SET ROLE operator_role")
        for mask in product([False, True], repeat=len(rights)):
            picked = ", ".join(compress(rights, mask))
            a.rows("REVOKE ALL ON parts FROM staff")
            if picked:
                a.rows(f"GRANT {picked} ON parts TO staff")
            for sql in queries:
                b.rows("BEGIN")
                yield ("column", picked, sql), result(b.ask(sql)[0])
                b.rows("ROLLBACK")

        a.rows("SELECT setval('serial_number',1)")
        for mask in product([False, True], repeat=3):
            picked = ", ".join(compress(["USAGE", "SELECT", "UPDATE"], mask))
            a.rows("REVOKE ALL ON SEQUENCE serial_number FROM staff")
            if picked:
                a.rows(f"GRANT {picked} ON SEQUENCE serial_number TO staff")
            for sql in ("SELECT nextval('serial_number')", "SELECT setval('serial_number',20)",
                        "SELECT currval('serial_number')", "SELECT lastval()", "SELECT last_value FROM serial_number"):
                yield ("sequence", picked, sql), result(b.ask(sql)[0])
        b.rows("PREPARE visible AS SELECT n FROM parts; PREPARE advance AS SELECT nextval('serial_number')")
        for action in ("GRANT", "REVOKE"):
            direction = "TO" if action == "GRANT" else "FROM"
            a.rows(f"{action} SELECT(n) ON parts {direction} staff; "
                   f"{action} ALL ON SEQUENCE serial_number {direction} staff")
            for statement in ("EXECUTE visible", "EXECUTE advance"):
                yield (action, statement), result(b.ask(statement)[0])
        a.rows("GRANT USAGE ON SEQUENCE serial_number TO staff")
        a.rows("VACUUM")
        a.rows("BEGIN; REVOKE SELECT(id) ON parts FROM staff; ALTER ROLE operator_role NOLOGIN; "
               "REVOKE USAGE ON SEQUENCE serial_number FROM staff")
        server.kill()
    server.start()
    with closing(server.connect()) as fresh:
        for sql in ("SELECT rolcanlogin FROM pg_roles WHERE rolname='operator_role'", "SET ROLE operator_role",
                    "SELECT id FROM parts", "SELECT n FROM parts", "SELECT last_value FROM serial_number",
                    "SELECT has_sequence_privilege('serial_number','USAGE')"):
            yield ("permissions after restart", sql), result(fresh.ask(sql)[0])


def temporary_keys(server):
    """Each login shadows the same permanent table and gets its own keys and commit actions."""
    with closing(server.connect()) as owner:
        owner.rows("CREATE TABLE worklist(id int PRIMARY KEY, note text); INSERT INTO worklist VALUES (99,'base'); "
                   "CREATE ROLE first_login LOGIN; CREATE ROLE next_login LOGIN; "
                   "GRANT SELECT ON worklist TO first_login,next_login")
    create = "CREATE TEMP TABLE worklist(id int PRIMARY KEY, note text UNIQUE)"
    read = "SELECT * FROM worklist ORDER BY id"
    with closing(server.connect(user="first_login")) as a, closing(server.connect(user="next_login")) as b:
        for step, (client, sql) in enumerate([
            (a, create), (b, read), (b, create), (a, "INSERT INTO worklist VALUES (1,'a')"),
            (b, "INSERT INTO worklist VALUES (1,'b')"), (a, read), (b, read),
            (a, "INSERT INTO worklist VALUES (1,'duplicate')"), (b, "INSERT INTO worklist VALUES (2,'b')"),
            (a, "INSERT INTO worklist VALUES(2,NULL),(3,NULL)"), (a, "UPDATE worklist SET id=1 WHERE id=2"),
            (a, "INSERT INTO worklist VALUES(2,'edit') ON CONFLICT(id) DO UPDATE SET note=excluded.note"),
            (a, "INSERT INTO worklist VALUES(2,'a') ON CONFLICT(id) DO UPDATE SET note=excluded.note"),
            (a, "INSERT INTO worklist VALUES(4,'x'),(4,'y') ON CONFLICT(id) DO UPDATE SET note=excluded.note"),
            (a, read), (a, "BEGIN"), (a, "SAVEPOINT x"), (a, "TRUNCATE worklist"),
            (b, read), (a, "ROLLBACK TO x"), (a, read), (a, "DROP TABLE worklist"), (a, read),
            (b, read), (a, "ROLLBACK"), (a, read), (a, "CREATE UNIQUE INDEX work_key ON worklist(note,id)"),
            (b, "CREATE UNIQUE INDEX work_key ON worklist(note,id)"), (a, "DROP INDEX work_key"),
            (a, "SELECT * FROM public.worklist"), (b, "SELECT * FROM pg_temp.worklist"),
            (a, "DISCARD TEMP"), (a, read), (b, read), (b, "DROP INDEX work_key"),
            (b, "BEGIN"), (b, "CREATE TEMP TABLE per_tx(id int PRIMARY KEY) ON COMMIT DELETE ROWS"),
            (b, "INSERT INTO per_tx VALUES(1)"), (b, "SELECT * FROM per_tx"), (b, "COMMIT"),
            (b, "SELECT * FROM per_tx"), (b, read), (a, "SELECT * FROM per_tx"),
        ]):
            yield ("temporary", step, sql), result(client.ask(sql)[0])
    with closing(server.connect(user="next_login")) as fresh:
        for sql in [read, "SELECT * FROM per_tx"]:
            yield ("reconnect", sql), result(fresh.ask(sql)[0])


def temporary_references(server):
    """The same names and ids in other sessions cannot satisfy a local reference."""
    parent = "CREATE TEMP TABLE basket(id int PRIMARY KEY)"
    child = ("CREATE TEMP TABLE contents(id int PRIMARY KEY, item int CONSTRAINT item_fk REFERENCES basket "
             "ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED)")
    read = "SELECT * FROM contents ORDER BY id"
    with closing(server.connect()) as owner:
        owner.rows("CREATE TABLE basket(id int PRIMARY KEY); INSERT INTO basket VALUES (99); "
                   "CREATE TABLE contents(id int PRIMARY KEY, item int REFERENCES basket); "
                   "INSERT INTO contents VALUES(99,99)")
    with closing(server.connect(user="first_login")) as a, closing(server.connect(user="next_login")) as b:
        for step, (client, sql) in enumerate([
            (a, parent), (b, parent), (a, child), (b, child),
            (a, "INSERT INTO basket VALUES(1)"), (b, "INSERT INTO basket VALUES(2)"),
            (a, "INSERT INTO contents VALUES(1,1)"), (b, "INSERT INTO contents VALUES(1,2)"),
            (a, "INSERT INTO contents VALUES(2,2)"), (a, "INSERT INTO contents VALUES(3,99)"),
            (a, "BEGIN"), (a, "SAVEPOINT retry"), (a, "INSERT INTO contents VALUES(2,2)"),
            (a, "SET CONSTRAINTS item_fk IMMEDIATE"), (a, "ROLLBACK TO retry"),
            (a, "UPDATE basket SET id=4"), (a, read), (b, read), (a, "ROLLBACK"), (a, read),
            (a, "BEGIN"), (a, "INSERT INTO contents VALUES(3,2)"), (a, "COMMIT"), (a, read),
            (b, "INSERT INTO contents VALUES(1,1) ON CONFLICT(id) DO UPDATE SET item=excluded.item"), (b, read),
            (b, "DELETE FROM basket"), (b, read), (a, read), (a, "TRUNCATE basket CASCADE"), (a, read),
            (a, "DROP TABLE basket CASCADE"), (a, "INSERT INTO contents VALUES(5,1)"), (a, read),
            (b, "INSERT INTO contents VALUES(1,1)"), (b, read),
            (b, "CREATE TEMP TABLE queue(id int PRIMARY KEY, item int)"), (b, "INSERT INTO queue VALUES(1,8)"),
            (b, "ALTER TABLE queue ADD CONSTRAINT q_fk FOREIGN KEY(item) REFERENCES basket"),
            (b, "ALTER TABLE queue ADD CONSTRAINT q_fk FOREIGN KEY(item) REFERENCES basket NOT VALID"),
            (b, "UPDATE queue SET id=4"), (b, "ALTER TABLE queue VALIDATE CONSTRAINT q_fk"),
            (b, "INSERT INTO basket VALUES(8)"), (b, "ALTER TABLE queue VALIDATE CONSTRAINT q_fk"),
            (b, "DELETE FROM basket"), (b, "SELECT * FROM queue"), (b, "SELECT * FROM basket"),
            (b, "BEGIN"), (b, "INSERT INTO contents VALUES(2,10)"), (b, "DROP TABLE contents"),
            (b, "ROLLBACK"), (b, read),
        ]):
            yield ("local reference", step, sql), result(client.ask(sql)[0])
    with closing(server.connect()) as owner:
        for step, sql in enumerate([read, "DELETE FROM basket", "BEGIN", parent, child, "INSERT INTO basket VALUES(99)",
                    "DELETE FROM public.basket", "ROLLBACK", read, "BEGIN",
                    "CREATE TEMP TABLE clear(id int PRIMARY KEY) ON COMMIT DELETE ROWS",
                    "CREATE TEMP TABLE survive(id int REFERENCES clear)", "INSERT INTO basket VALUES(100)",
                    "COMMIT", "SELECT * FROM basket ORDER BY id", "DROP TABLE contents,basket"]):
            yield ("permanent reference", step, sql), result(owner.ask(sql)[0])


def schema_sessions(server):
    """Keep the search path local and recheck it when names and permissions change."""
    with closing(server.connect()) as a, closing(server.connect()) as b, closing(server.connect(user="next_login")) as reader:
        a.rows("CREATE SCHEMA cold; CREATE TABLE cold.stores(id int PRIMARY KEY); CREATE TABLE stores(id int PRIMARY KEY); "
               "INSERT INTO cold.stores VALUES (12); INSERT INTO stores VALUES (15); "
               "GRANT SELECT ON cold.stores, public.stores TO next_login")
        read = "SELECT * FROM stores"
        path = "SET search_path=cold,public"
        for step, (client, sql) in enumerate([
            (b, path), (a, read), (b, read), (reader, path), (reader, read), (reader, "SELECT * FROM cold.stores"),
            (a, "GRANT USAGE ON SCHEMA cold TO next_login"), (reader, read), (reader, "SELECT * FROM cold.stores"),
            (a, "BEGIN"), (a, "REVOKE USAGE ON SCHEMA cold FROM next_login"), (reader, read),
            (a, "COMMIT"), (reader, read), (reader, "SELECT * FROM cold.stores"),
            (b, "PREPARE inventory AS " + read), (b, "EXECUTE inventory"),
            (a, "DROP SCHEMA cold CASCADE"), (b, "EXECUTE inventory"), (a, "DROP TABLE stores"),
        ]):
            yield ("schemas", step, sql), result(client.ask(sql)[0])


def schema_creators(server):
    """Exercise grants and ownership changes without reconnecting."""
    with closing(server.connect()) as admin, closing(server.connect(user="first_login")) as owner, \
            closing(server.connect(user="next_login")) as writer:
        admin.rows("CREATE SCHEMA shipping AUTHORIZATION first_login")
        create = "CREATE TABLE shipping.loads(id serial PRIMARY KEY, code text)"
        rights = "SELECT has_schema_privilege('shipping','CREATE'),has_schema_privilege('shipping','USAGE')"
        for step, (client, sql) in enumerate([
            (owner, rights), (writer, create), (owner, "GRANT USAGE,CREATE ON SCHEMA shipping TO next_login"),
            (writer, rights), (writer, create), (writer, "INSERT INTO shipping.loads(code) VALUES('Box') RETURNING id"),
            (owner, "BEGIN"), (owner, "REVOKE CREATE ON SCHEMA shipping FROM next_login"),
            (writer, rights), (owner, "ROLLBACK"), (writer, rights),
            (writer, "CREATE UNIQUE INDEX container ON shipping.loads(lower(code))"),
            (owner, "REVOKE CREATE ON SCHEMA shipping FROM next_login"), (writer, rights),
            (writer, "CREATE INDEX unloaded ON shipping.loads(code)"),
            (writer, "INSERT INTO shipping.loads(code) VALUES('BOX') ON CONFLICT(lower(code)) DO NOTHING"),
            (writer, "SELECT * FROM shipping.loads ORDER BY id"),
            (admin, "ALTER SCHEMA shipping OWNER TO next_login"),
            (owner, rights), (writer, rights), (owner, "DROP SCHEMA shipping CASCADE"),
            (writer, "GRANT USAGE ON SCHEMA shipping TO first_login WITH GRANT OPTION"),
            (owner, "GRANT USAGE ON SCHEMA shipping TO PUBLIC"), (owner, rights),
            (writer, "REVOKE GRANT OPTION FOR USAGE ON SCHEMA shipping FROM first_login"),
            (writer, "REVOKE GRANT OPTION FOR USAGE ON SCHEMA shipping FROM first_login CASCADE"),
            (owner, rights), (writer, "GRANT USAGE ON SCHEMA shipping TO first_login WITH GRANT OPTION"),
            (writer, "CREATE TABLE shipping.spare(n int)"), (writer, "DROP TABLE shipping.spare"),
        ]):
            yield ("create in schema", step, sql), result(client.ask(sql)[0])


def binary_copy(server):
    """Compare the bytes in both COPY directions, including an import that fails after one row."""
    with closing(server.connect()) as client:
        columns = "(id int PRIMARY KEY, value text, raw bytea, n numeric, d date, a int[], j jsonb)"
        client.rows(f"CREATE TABLE to_send{columns}; CREATE TABLE received{columns}")
        client.rows(r"""INSERT INTO to_send VALUES (1,'café', '\x00ff', -12.340, '2001-02-03', '{1,NULL,3}', '{"x":2}'),
                        (2,NULL,NULL,NULL,NULL,NULL,NULL), (3,'','','0','infinity','{}','null')""")
        send = "COPY (SELECT * FROM to_send ORDER BY id) TO STDOUT WITH (FORMAT binary)"
        take = "COPY received FROM STDIN WITH (FORMAT binary)"
        yield "export binary", result(client.ask(send)[0])
        data = bytes(client.stdout)
        yield "binary stream", (client.copy_format, data)
        yield "import binary", (result(client.ask(take, stdin=data)[0]), client.copy_format)
        yield "read back binary", client.rows("SELECT * FROM received ORDER BY id")
        client.rows("TRUNCATE received")
        header = b"PGCOPY\n\xff\r\n\0" + bytes(8)
        for label, bad in [
            ("bad signature", b"wrong"), ("no flags", header[:11]), ("no length", header[:15]),
            ("old oids", header[:11] + struct.pack("!II", 65536, 0)),
            ("unknown flags", header[:11] + struct.pack("!II", 131072, 0)),
            ("negative extension", header[:15] + struct.pack("!i", -1)),
            ("short extension", header[:15] + struct.pack("!i", 2) + b"x"),
            ("wrong width", header + bytes(2)), ("negative field", header + struct.pack("!hi", 7, -2)),
            ("short row", data[:-5]), ("after trailer", data + b"x"),
        ]:
            yield ("bad binary", label), result(client.ask(take, stdin=bad)[0])
        yield "binary rollback", client.rows("SELECT count(*) FROM received")
        for option in ["HEADER", "DELIMITER ' '", "NULL 'x'", "QUOTE 'X'", "ESCAPE 'X'"]:
            query = f"COPY received TO STDOUT (FORMAT binary, {option})"
            yield ("binary option", option), result(client.ask(query)[0])
        yield "empty binary", result(client.ask("COPY BINARY received TO STDOUT")[0])
        yield "empty stream", bytes(client.stdout)
        client.rows("DROP TABLE received, to_send")
        client.rows("CREATE TYPE parcel AS (code integer, note varchar(8), qty numeric(6,2))")
        client.rows("CREATE TABLE routes(id integer, p parcel); CREATE TABLE loaded(id integer, p parcel)")
        client.rows("INSERT INTO routes VALUES(1,ROW(4,'blue',35.20)),(2,NULL),(3,ROW(6,NULL,1.23))")
        yield "export composite", result(client.ask("COPY (SELECT * FROM routes ORDER BY id) TO STDOUT (FORMAT binary)")[0])
        records = bytes(client.stdout)
        yield "composite bytes", records
        load = "COPY loaded FROM STDIN (FORMAT binary)"
        yield "load composite", result(client.ask(load, stdin=records)[0])
        yield "read composite", client.rows("SELECT id, (p).code, (p).note, (p).qty FROM loaded ORDER BY id")
        client.rows("TRUNCATE loaded")
        yield "truncated composite", result(client.ask(load, stdin=records[:-6])[0])
        yield "composite rollback", client.rows("SELECT count(*) FROM loaded")
        client.rows("DROP TABLE loaded, routes; DROP TYPE parcel")


def notifications(server):
    """A notification carries the sender's process number and reaches idle clients without a query."""
    with closing(server.connect()) as first, closing(server.connect()) as second, closing(server.connect()) as sender:
        def received(client, count):
            processes = {first.process: "first", second.process: "second", sender.process: "sender"}
            return [(processes[pid], name, text) for pid, name, text in client.take_notifications(count)]

        first.rows("LISTEN events; LISTEN other")
        second.rows("BEGIN; LISTEN events")
        sender.rows("BEGIN; NOTIFY events, 'one'; NOTIFY events, 'two'; SAVEPOINT s; NOTIFY events, 'gone'; "
                    "ROLLBACK TO s; NOTIFY events, 'one'")
        yield "before sender commits", first.take_notifications(1, 0.12)
        sender.rows("COMMIT")
        yield "idle listener", received(first, 2)
        second.rows("COMMIT")
        first.rows("BEGIN")
        sender.rows("BEGIN; NOTIFY events, 'gone'; ROLLBACK")
        yield "bound notify", result(sender.ask("SELECT pg_notify($1, $2)", ["events", "été"])[0])
        yield "second listener", received(second, 1)
        yield "waiting listener", first.take_notifications(1, 0.12)
        first.rows("ROLLBACK")
        yield "listener rolled back", received(first, 1)
        second.rows("BEGIN; UNLISTEN *")
        first.rows("NOTIFY events")
        yield "sender is a listener", received(first, 1)
        second.rows("COMMIT")
        first.rows("BEGIN; UNLISTEN other; ROLLBACK")
        sender.rows("NOTIFY events; NOTIFY other, 'different'")
        yield "two channels", received(first, 2)
        second.rows("SELECT 1")
        yield "unsubscribed", received(second, 0)
        sender.rows("BEGIN; LISTEN events; NOTIFY events, 'last'; COMMIT")
        yield "subscribe and send", received(sender, 1)
        yield "both listeners", received(first, 1)
        first.rows("DISCARD ALL")
        sender.rows("NOTIFY events, 'later'")
        first.rows("SELECT 1")
        yield "discard channels", received(first, 0)


def renamed_schema(server):
    """Check what an existing connection sees during a rename and after a rollback."""
    with closing(server.connect()) as owner, closing(server.connect()) as client:
        owner.rows("CREATE SCHEMA yard; CREATE TABLE yard.items(id serial PRIMARY KEY, label text); "
                   "CREATE SEQUENCE yard.next_item START 30; INSERT INTO yard.items(label) VALUES('box'); "
                   "CREATE VIEW inventory_view AS SELECT label FROM yard.items")
        read = "SELECT * FROM yard.items"
        path = "SET search_path=yard,public"
        for step, (who, sql) in enumerate([
            (client, path), (client, "PREPARE item_rows AS SELECT * FROM items"), (client, "EXECUTE item_rows"),
            (client, "SELECT nextval('yard.next_item')"), (client, "SELECT nextval('yard.items_id_seq')"),
            (owner, "BEGIN"), (owner, "ALTER SCHEMA yard RENAME TO deliveries"),
            (owner, "SELECT label FROM deliveries.items"), (client, "SELECT to_regnamespace('deliveries')"),
            (owner, "ROLLBACK"), (client, "EXECUTE item_rows"),
            (owner, "ALTER SCHEMA yard RENAME TO deliveries"), (client, "SELECT current_schema()"),
            (client, read), (client, "SELECT * FROM deliveries.items"), (client, "SELECT * FROM inventory_view"),
            (client, "SELECT currval('deliveries.next_item')"), (client, "SELECT currval('deliveries.items_id_seq')"),
            (client, "SELECT lastval()"), (client, "EXECUTE item_rows"), (client, "SET search_path=deliveries,public"),
            (client, "EXECUTE item_rows"), (client, "BEGIN"), (client, "ALTER SCHEMA deliveries RENAME TO warehouse"),
            (client, "SELECT nextval('warehouse.next_item')"), (client, "ROLLBACK"),
            (client, "SELECT currval('deliveries.next_item'),lastval()"),
            (client, "SELECT nextval('deliveries.next_item')"), (owner, "CREATE SCHEMA yard"),
            (owner, "CREATE TABLE yard.items(id int PRIMARY KEY,label text)"), (owner, "INSERT INTO yard.items VALUES(5,'crate')"),
            (client, path), (client, "EXECUTE item_rows"), (client, "SELECT * FROM inventory_view"),
            (owner, "CREATE SEQUENCE yard.next_item"),
            (client, "SELECT currval('yard.next_item')"), (client, "SELECT lastval()"),
            (owner, "ALTER SEQUENCE deliveries.next_item INCREMENT BY 2"),
            (owner, "ALTER TABLE deliveries.items ADD COLUMN n int DEFAULT 7"),
            (owner, "VACUUM"), (client, "SELECT currval('deliveries.items_id_seq')"),
            (client, "SELECT currval('deliveries.next_item'),lastval()"),
            (client, "SELECT nextval('deliveries.next_item')"),
            (owner, "ALTER SEQUENCE deliveries.next_item RENAME TO item_ticket"),
            (owner, "CREATE SEQUENCE deliveries.next_item"), (client, "SELECT lastval()"),
            (client, "SELECT currval('deliveries.next_item')"), (client, "SELECT currval('deliveries.item_ticket')"),
            (client, "BEGIN"), (client, "DROP SEQUENCE deliveries.item_ticket"), (client, "SELECT lastval()"),
            (client, "ROLLBACK"), (client, "SELECT lastval()"),
            (owner, "DROP SEQUENCE deliveries.item_ticket"), (client, "SELECT lastval()"),
        ]):
            yield ("renamed schema", step, sql), result(who.ask(sql)[0])


def relation_owners(server):
    """Changes to owners and filtered keys must reach already connected users."""
    with closing(server.connect()) as owner, closing(server.connect(user="first_login")) as a, closing(server.connect(user="next_login")) as b:
        owner.rows("GRANT USAGE ON SCHEMA public TO PUBLIC; CREATE TABLE tickets(id int PRIMARY KEY, name text, closed int); "
                   "CREATE UNIQUE INDEX current_ticket ON tickets(name) WHERE closed IS NULL; "
                   "ALTER TABLE tickets OWNER TO first_login; CREATE SEQUENCE ticket_id; ALTER SEQUENCE ticket_id OWNER TO first_login")
        read = "SELECT id FROM tickets WHERE name='a' AND closed IS NULL"
        for step, (client, sql) in enumerate([
            (a, "INSERT INTO tickets VALUES(1,'a',NULL),(2,'a',1)"), (a, "SELECT nextval('ticket_id')"),
            (b, read), (b, "SELECT nextval('ticket_id')"), (a, "GRANT SELECT ON tickets TO next_login"),
            (b, read), (a, "BEGIN"), (a, "UPDATE tickets SET closed=2 WHERE id=1"),
            (a, "UPDATE tickets SET closed=NULL WHERE id=2"), (b, read), (a, read), (a, "ROLLBACK"), (b, read),
            (a, "PREPARE current_row AS " + read), (a, "EXECUTE current_row"),
            (owner, "ALTER TABLE tickets OWNER TO next_login"), (a, "EXECUTE current_row"),
            (owner, "ALTER SEQUENCE ticket_id OWNER TO next_login"), (a, "SELECT nextval('ticket_id')"),
            (b, "SELECT nextval('ticket_id')"), (b, "UPDATE tickets SET closed=NULL WHERE id=2"),
            (a, "DROP TABLE tickets"), (b, read), (b, "DROP TABLE tickets"), (b, "DROP SEQUENCE ticket_id"),
        ]):
            yield ("owner", step, sql), result(client.ask(sql)[0])


def delegated_rights(server):
    with closing(server.connect()) as owner, closing(server.connect(user="first_login")) as grantor, \
            closing(server.connect(user="next_login")) as reader:
        owner.rows("CREATE TABLE shared_values(id int, note text); INSERT INTO shared_values VALUES(1,'kept'); "
                   "GRANT SELECT(id) ON shared_values TO first_login WITH GRANT OPTION")
        read = "SELECT id FROM shared_values"
        revoke = "REVOKE GRANT OPTION FOR SELECT(id) ON shared_values FROM first_login"
        grant = "GRANT SELECT(id) ON shared_values TO next_login"
        for step, (client,sql) in enumerate([
            (grantor, grant), (reader, read), (reader, "SELECT note FROM shared_values"),
            (owner, revoke), (reader, read), (owner, "BEGIN"), (owner, revoke + " CASCADE"),
            (owner, "ROLLBACK"), (reader, read), (owner, revoke + " CASCADE"),
            (reader, read), (grantor, read), (grantor, grant), (reader, read),
        ]):
            yield ("delegation", step, sql), result(client.ask(sql)[0])

        owner.rows("CREATE ROLE editors_group; GRANT SELECT(note) ON shared_values TO editors_group; "
                   "GRANT editors_group TO first_login WITH ADMIN OPTION")
        grant = "GRANT editors_group TO next_login"
        revoke = "REVOKE ADMIN OPTION FOR editors_group FROM first_login"
        read = "SELECT note FROM shared_values"
        for step, (client, sql) in enumerate([
            (grantor, grant), (reader, read), (reader, "GRANT editors_group TO member_login"),
            (owner, revoke), (reader, read), (owner, "BEGIN"), (owner, revoke + " CASCADE"),
            (owner, "ROLLBACK"), (reader, read), (owner, revoke + " CASCADE"),
            (reader, read), (grantor, read), (grantor, grant), (reader, read),
        ]):
            yield ("membership", step, sql), result(client.ask(sql)[0])

        for step, (client, sql) in enumerate([
            (owner, "GRANT editors_group TO first_login WITH ADMIN OPTION GRANTED BY postgres"),
            (grantor, grant + " GRANTED BY postgres"), (reader, read),
            (grantor, grant + " GRANTED BY SESSION_USER"), (reader, read),
            (owner, grant + " GRANTED BY CURRENT_ROLE"),
            (grantor, "REVOKE editors_group FROM next_login GRANTED BY postgres"),
            (grantor, "REVOKE editors_group FROM next_login GRANTED BY CURRENT_USER"), (reader, read),
            (owner, "REVOKE editors_group FROM next_login GRANTED BY postgres"), (reader, read),
            (grantor, "GRANT SELECT(note) ON shared_values TO next_login GRANTED BY postgres"), (reader, read),
        ]):
            yield ("grantor", step, sql), result(client.ask(sql)[0])


def deferred_keys(server):
    """Check the final committed rows across two sessions and a lost transaction."""
    with closing(server.connect()) as a, closing(server.connect()) as b:
        a.rows("CREATE ROLE report_reader NOLOGIN; CREATE TABLE prices(id numeric PRIMARY KEY); "
               "CREATE TABLE lines(price numeric REFERENCES prices DEFERRABLE INITIALLY DEFERRED); "
               "GRANT SELECT ON prices TO report_reader")
        a.rows("BEGIN; INSERT INTO lines VALUES (1.00)")
        b.rows("INSERT INTO prices VALUES (1.0)")
        yield "late parent", result(a.ask("COMMIT")[0])
        b.rows("SET ROLE report_reader; PREPARE read_prices AS SELECT id FROM prices")
        yield "granted", result(b.ask("EXECUTE read_prices")[0])
        a.rows("REVOKE SELECT ON prices FROM report_reader")
        yield "revoked", result(b.ask("EXECUTE read_prices")[0])
        b.rows("RESET ROLE")
        a.rows("BEGIN; DELETE FROM prices")
        yield "referenced at commit", result(a.ask("COMMIT")[0])
        a.rows("CREATE ROLE editors; GRANT editors TO report_reader; "
               "CREATE TABLE legacy(price numeric, note text); INSERT INTO legacy VALUES (8, 'old'); "
               "ALTER TABLE legacy ADD CONSTRAINT legacy_price FOREIGN KEY (price) REFERENCES prices NOT VALID; "
               "GRANT SELECT, INSERT, UPDATE ON legacy TO editors")
        b.rows("SET ROLE report_reader; PREPARE revise AS UPDATE legacy SET note='edited' RETURNING price")
        yield "inherited write", result(b.ask("EXECUTE revise")[0])
        a.rows("REVOKE editors FROM report_reader")
        yield "revoked membership", result(b.ask("EXECUTE revise")[0])
        a.rows("GRANT editors TO report_reader WITH SET FALSE; REVOKE UPDATE ON legacy FROM editors")
        yield "revoked write", result(b.ask("EXECUTE revise")[0])
        b.rows("RESET ROLE; BEGIN; INSERT INTO lines VALUES (3.00); INSERT INTO prices VALUES (4.0); "
               "REVOKE editors FROM report_reader; INSERT INTO prices VALUES (8); "
               "ALTER TABLE legacy VALIDATE CONSTRAINT legacy_price")
        server.kill()
    server.start()
    with closing(server.connect()) as fresh:
        for sql in ("SELECT * FROM lines", "SELECT * FROM prices", "INSERT INTO prices VALUES (1.000)",
                    "INSERT INTO lines VALUES (3)", "SET ROLE report_reader", "SELECT id FROM prices",
                    "SELECT * FROM legacy", "UPDATE legacy SET note='lost'", "INSERT INTO legacy VALUES (9,'bad')",
                    "INSERT INTO legacy VALUES (1,'ok')", "SELECT * FROM legacy ORDER BY price", "RESET ROLE",
                    "SELECT convalidated FROM pg_constraint WHERE conname='legacy_price'",
                    "ALTER TABLE legacy VALIDATE CONSTRAINT legacy_price", "INSERT INTO prices VALUES (8)",
                    "ALTER TABLE legacy VALIDATE CONSTRAINT legacy_price",
                    "SELECT convalidated, condeferrable FROM pg_constraint WHERE conname='legacy_price'"):
            yield ("deferred after restart", sql), result(fresh.ask(sql)[0])


def recover(server):
    workers, rounds = 4, 12
    start = Barrier(workers)

    def pay(worker):
        with closing(server.connect()) as client:
            start.wait(timeout=20)
            for step in range(rounds):
                entry = worker * rounds + step
                client.rows("BEGIN")
                client.rows(f"INSERT INTO ledger VALUES ({entry}, {worker})")
                client.rows("UPDATE account SET balance = balance + 1 WHERE id = 1")
                client.rows("SAVEPOINT s; DELETE FROM ledger WHERE id = %d; ROLLBACK TO s" % entry)
                if client.ask("COMMIT")[0].tag != "COMMIT":
                    raise AssertionError(f"{server.name} did not acknowledge entry {entry}")

    with closing(server.connect()) as client:
        client.rows("CREATE TYPE priority AS ENUM ('low','high'); ALTER TYPE priority ADD VALUE 'medium' BEFORE 'high'")
        client.rows("CREATE TABLE parcels_index(n int, label text, gone int); "
                    "CREATE UNIQUE INDEX item_number ON parcels_index(n) INCLUDE(label); "
                    "CREATE UNIQUE INDEX item_name ON parcels_index(lower(label)) WHERE gone IS NULL; "
                    "INSERT INTO parcels_index VALUES(1,'One',NULL),(2,'One',1)")
        client.rows("CREATE SCHEMA parcels; CREATE TABLE parcels.outgoing(n int) PARTITION BY RANGE(n); "
                    "CREATE TABLE early_parcels PARTITION OF parcels.outgoing FOR VALUES FROM (0) TO (10); "
                    "CREATE INDEX route ON parcels.outgoing(n); INSERT INTO parcels.outgoing VALUES(3)")
        client.rows("CREATE SCHEMA freight; CREATE TYPE freight.state AS ENUM ('ready','sent'); "
                    "CREATE DOMAIN freight.units AS int CHECK (VALUE > 0); "
                    "CREATE TABLE freight.trips(id int, label text, n freight.units); "
                    "CREATE UNIQUE INDEX trip_code ON freight.trips(id,upper(label)) INCLUDE(n); "
                    "ALTER DOMAIN freight.units RENAME TO items; ALTER TYPE freight.state RENAME TO progress; "
                    "INSERT INTO freight.trips VALUES(8,'east',2); CREATE TABLE trip_updates(origin text); "
                    "CREATE FUNCTION log_trip() RETURNS trigger LANGUAGE plpgsql AS "
                    "$$ BEGIN INSERT INTO trip_updates VALUES(TG_TABLE_SCHEMA); RETURN NULL; END $$; "
                    "CREATE TRIGGER trip_log AFTER UPDATE OF n ON freight.trips EXECUTE FUNCTION log_trip(); "
                    "CREATE TABLE freight.bins(id int, code text) PARTITION BY RANGE(id); "
                    "CREATE TABLE freight.bin_rows PARTITION OF freight.bins FOR VALUES FROM (0) TO (10); "
                    "CREATE UNIQUE INDEX bin_key ON freight.bins(id,lower(code)); "
                    "INSERT INTO freight.bins VALUES (3,'A'); ALTER SCHEMA freight RENAME TO transit")
        client.rows("VACUUM")
        client.rows("CREATE TABLE buckets(id int PRIMARY KEY, amount int) PARTITION BY RANGE(id); "
                    "CREATE TABLE small_bucket PARTITION OF buckets FOR VALUES FROM (0) TO (10); "
                    "CREATE INDEX amount_lookup ON buckets(amount); INSERT INTO buckets VALUES(2,30)")
        client.rows("CREATE TABLE ledger (id int PRIMARY KEY, worker int NOT NULL)")
        client.rows("CREATE INDEX posted ON ledger (worker) WHERE id >= 0")
        client.rows("UPDATE account SET balance = 0")
    with ThreadPoolExecutor(max_workers=workers) as pool:
        list(pool.map(pay, range(workers)))

    expected = [(str(i), str(i // rounds)) for i in range(workers * rounds)]
    for crash in range(2):
        with closing(server.connect()) as a, closing(server.connect()) as b, closing(server.connect()) as waiting:
            a.rows("CREATE TEMP TABLE buckets(id int PRIMARY KEY); INSERT INTO buckets VALUES(1)")
            a.rows("BEGIN; DROP INDEX amount_lookup; LOCK account; UPDATE account SET balance = -1")
            b.rows("BEGIN; DELETE FROM ledger WHERE id = 0; INSERT INTO ledger VALUES (-1, -1)")
            waiting.send("UPDATE account SET balance = -2")
            if waiting.answered(0.05):
                raise AssertionError(f"{server.name} did not block the third session")
            server.kill()
        server.start()
        with closing(server.connect()) as fresh:
            fresh.rows("INSERT INTO transit.bins VALUES(3,'a') ON CONFLICT(lower(code),id) DO NOTHING")
            assert fresh.rows("SELECT code FROM transit.bins") == [("A",)]
            assert fresh.rows("SELECT enum_range(NULL::transit.progress)::text") == [("{ready,sent}",)]
            fresh.rows("INSERT INTO transit.trips VALUES(8,'EAST',9) ON CONFLICT(id,upper(label)) DO NOTHING")
            assert fresh.ask("INSERT INTO transit.trips VALUES(9,'west',0)")[0].outcome == "23514"
            fresh.rows("UPDATE transit.trips SET label=label; UPDATE transit.trips SET n=n+1")
            assert fresh.rows("SELECT label,n FROM transit.trips") == [("east", str(crash + 3))]
            assert fresh.rows("SELECT origin FROM trip_updates") == [("transit",)] * (crash + 1)
            fresh.rows("INSERT INTO parcels_index VALUES(3,'ONE',NULL) ON CONFLICT(lower(label)) WHERE gone IS NULL DO NOTHING; "
                       "INSERT INTO parcels_index VALUES(1,'Other',NULL) ON CONFLICT(n) DO NOTHING")
            assert fresh.rows("SELECT n,label FROM parcels_index ORDER BY n") == [("1","One"),("2","One")]
            assert fresh.rows("SELECT has_schema_privilege('first_login','shipping','USAGE WITH GRANT OPTION')") == [("t",)]
            assert fresh.rows("SELECT reltype::regtype FROM pg_class WHERE relname='parcels_index'") == [("parcels_index",)]
            assert fresh.rows("SELECT n FROM parcels.outgoing WHERE n=3") == [("3",)]
            assert fresh.rows("SELECT enumlabel,enumsortorder FROM pg_enum WHERE enumtypid='priority'::regtype "
                              "ORDER BY enumsortorder") == [("low", "1"), ("medium", "1.5"), ("high", "2")]
            assert fresh.rows("SELECT nspowner::regrole FROM pg_namespace WHERE nspname='shipping'") == [("next_login",)]
            with closing(server.connect(user="next_login")) as writer:
                writer.rows("INSERT INTO shipping.loads(code) VALUES('box') ON CONFLICT(lower(code)) DO NOTHING")
                assert writer.rows("SELECT code FROM shipping.loads") == [("Box",)]
            assert fresh.rows("SELECT id FROM buckets WHERE amount=30") == [("2",)]
            assert fresh.rows("SELECT indexname FROM pg_indexes WHERE tablename='small_bucket' ORDER BY indexname") == [
                ("small_bucket_amount_idx",), ("small_bucket_pkey",)]
            fresh.rows("INSERT INTO buckets VALUES(2,50) ON CONFLICT(id) DO NOTHING")
            fresh.rows("BEGIN; LOCK account, ledger NOWAIT")
            actual = fresh.rows("SELECT * FROM ledger ORDER BY id")
            balance = fresh.rows("SELECT balance FROM account WHERE id = 1")
            if actual != expected or balance != [(str(len(expected)),)]:
                raise AssertionError(f"{server.name} after restart {crash + 1}: {balance}, {actual}")
            for worker in range(workers):
                rows = fresh.rows(f"SELECT * FROM ledger WHERE worker = {worker} AND id >= 0 ORDER BY id")
                if rows != [row for row in expected if row[1] == str(worker)]:
                    raise AssertionError(f"{server.name} returned wrong entries for worker {worker}")
            fresh.rows("COMMIT")
            if crash:
                break
            # The next crash must also recover a write made after the previous restart.
            fresh.rows(f"BEGIN; INSERT INTO ledger VALUES ({len(expected)}, 0); "
                       "UPDATE account SET balance = balance + 1; COMMIT")
            expected.append((str(len(expected)), "0"))


def lost_reply(server):
    """Either outcome is legal if a client sent COMMIT and never read the reply."""
    with closing(server.connect()) as writer:
        writer.rows("CREATE TABLE debit(id int PRIMARY KEY); CREATE TABLE credit(id int PRIMARY KEY)")
        writer.rows("BEGIN; INSERT INTO debit VALUES (1); INSERT INTO credit VALUES (1)")
        writer.send("COMMIT")
        server.kill()
    server.start()
    with closing(server.connect()) as fresh:
        debit = fresh.rows("SELECT id FROM debit")
        credit = fresh.rows("SELECT id FROM credit")
        if debit != credit or debit not in ([], [("1",)]):
            raise AssertionError(f"{server.name} split a transfer after losing the reply: {debit}, {credit}")


def check(server):
    with server:
        with closing(server.connect()) as setup:
            # Leave a gap in table numbers before VACUUM.
            setup.rows("CREATE TABLE unused(id int); CREATE TABLE account(id int PRIMARY KEY, balance int); "
                       "DROP TABLE unused; INSERT INTO account VALUES (1, 0)")
        results = dict(pairs(server))
        results.update(definitions(server))
        results.update(locked_index_rows(server))
        results.update(index_savepoints(server))
        results.update(release(server))
        results.update(related(server))
        results.update(changed_rows(server))
        results.update(updated_twice(server))
        results.update(table_privileges(server))
        results.update(scoped_privileges(server))
        results.update(login_privileges(server))
        results.update(temporary_keys(server))
        results.update(temporary_references(server))
        results.update(relation_owners(server))
        results.update(schema_sessions(server))
        results.update(renamed_schema(server))
        results.update(notifications(server))
        results.update(binary_copy(server))
        results.update(schema_creators(server))
        results.update(delegated_rights(server))
        results.update(deferred_keys(server))
        recover(server)
        lost_reply(server)
        print(f"{server.name} recovered 48 concurrent commits and a later write. The transfer was atomic.")
        return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--program")
    parser.add_argument("--bin")
    args = parser.parse_args()
    program = lemmadb_program(args.program)
    reference = check(Postgres(args.bin, quick=False))
    actual = check(LemmaDB(program))
    differences = [f"{case}: PostgreSQL {expected}, LemmaDB {actual.get(case)}"
                   for case, expected in reference.items() if actual.get(case) != expected]
    if differences:
        raise SystemExit("\n".join(differences))
    print(f"All {len(reference)} session results match, including all 64 pairs of table lock modes")


if __name__ == "__main__":
    main()
