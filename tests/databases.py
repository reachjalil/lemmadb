#!/usr/bin/env python3
"""Make and use databases on PostgreSQL 19 and on LemmaDB, and compare what each client hears.

usage: databases.py [PART ...] [--program PATH] [--bin FOLDER]

A part is a function below whose name begins with `play_`. It has sessions that connect to databases by their names and
say something there. Each part runs on both servers, and all that they answer has to be the same: rows, tags, errors with
their details and places, and notices. Without a PART all of them run.

Hints aren't compared, since LemmaDB has some that PostgreSQL doesn't. LemmaDB's first database gets its name in a way of
its own, which crates/lemmadb/tests/databases.rs tests. Here it has one that no part uses.
"""
import argparse
import difflib
import sys

from answers import text
from client import Lost
from servers import LemmaDB, Postgres, lemmadb_program

# PostgreSQL copies a database file by file, which takes a busy machine a while.
PATIENCE = 300
TABLE = "CREATE TABLE item (id int PRIMARY KEY, name text); INSERT INTO item VALUES (1, 'lamp'), (2, 'chair')"


class Stage:
    """A server with a database `shop` that has rows, the sessions on it by their names, and all that was said"""

    def __init__(self, server):
        self.server, self.sessions, self.said = server, {}, []
        if server.name == "LemmaDB":
            server.connect(database="the first").rows(TABLE)
        server.connect(seconds=PATIENCE).rows("CREATE DATABASE shop")
        server.connect(database="shop").rows(TABLE)

    def connect(self, who, database):
        try:
            self.sessions[who] = self.server.connect(database=database, seconds=PATIENCE)
            heard = "    connected"
        except Lost as lost:
            heard = shown([lost.error or {"M": str(lost)}])
        self.said.append(f"{who} connects to {database!r}\n{heard}")

    def ask(self, who, *statements, params=None):
        """Sends one text after the other, and notes what comes back. A session can end by that."""
        for sql in statements:
            client = self.sessions[who]
            try:
                answers, last = client.ask(sql, params), []
            except Lost as lost:
                answers, last = [], [lost.error or {"M": str(lost)}]
            heard = [shown(client.notices), text([plain(it) for it in answers]), shown(last), f"    {client.status}"]
            self.said.append("\n".join([f"{who}> {sql}", *filter(None, heard)]))

    def leave(self, who):
        self.sessions.pop(who).close()

    def end(self, who):
        """The server has ended this session, and has said why."""
        self.said.append(f"{who} hears\n{shown([self.sessions.pop(who).farewell()])}")


def plain(answer):
    if answer.error:
        answer.error.pop("H", None)
    return answer


def shown(errors):
    """Notices, and errors that end a session"""
    return "\n".join("    " + " ".join(f"{letter}={error[letter]}" for letter in "SCMDP" if letter in error)
                     for error in errors)


# ---- The parts

def play_names(stage):
    """Each name is a database of its own, whatever a file system thinks of it."""
    stage.connect("boss", "postgres")
    wide = "w" * 64
    names = ["Shop", "SHOP", "é", "e\u0301", "a/b", "..", ".", "a%2fb", 'x"y', "x'y", " ", "-", "a\tb", "ſhop", "語" * 21, wide]
    for name in ["nothing", "template0", *names]:
        stage.connect("nobody", name)
    stage.connect("boss", "")
    stage.ask("boss", "SELECT current_database()")
    for name in ["a\nb", "a\rb"]:
        stage.ask("boss", f'CREATE DATABASE "{name}"', f'ALTER DATABASE shop RENAME TO "{name}"')
        stage.connect("refused", name)
    for name in names:
        stage.ask("boss", 'CREATE DATABASE "{}"'.format(name.replace('"', '""')))
    for name in names:
        stage.connect(name, name)
        stage.ask(name, "CREATE TABLE own (name text)", "INSERT INTO own VALUES (current_database())")
    for name in names:
        stage.ask(name, "SELECT name FROM own", "SELECT * FROM item")
        front = '"{}".public.own'.format(name.replace('"', '""'))
        stage.ask(name, f"SELECT {front}.name FROM {front}", "SELECT * FROM shop.public.own")
    stage.connect("cut", wide[1:])
    stage.ask("cut", "SELECT name FROM own")
    stage.connect("dev", "shop")
    stage.ask("dev", "SELECT * FROM item ORDER BY id", "SELECT * FROM own")


def play_create(stage):
    stage.connect("boss", "postgres")
    stage.ask("boss", "CREATE DATABASE one", "CREATE DATABASE one", "CREATE DATABASE shop", "CREATE DATABASE postgres",
              "CREATE DATABASE template1", "create database ONE", 'CREATE DATABASE "One"', f"CREATE DATABASE {'l' * 70}",
              "CREATE DATABASE", "CREATE DATABASE 'two'", "CREATE DATABASE select", "CREATE DATABASE two.three",
              "CREATE DATABASE two, three", "CREATE DATABASE IF NOT EXISTS two")
    stage.ask("boss", "CREATE DATABASE two", params=())
    stage.ask("boss", "CREATE DATABASE $1", params=("three",))
    stage.connect("two", "two")
    stage.ask("two", "SELECT current_database()", "SELECT * FROM item")


def play_options(stage):
    stage.connect("boss", "postgres")
    fine = ["WITH", """WITH ENCODING = "unicode" """, "encoding utf8 template template0", "ENCODING 6 TEMPLATE = template1",
            """OWNER "postgres" LC_COLLATE = 'C' LC_CTYPE 'C' ENCODING 'UTF-8'""", "OWNER = postgres LOCALE 'C'",
            "TEMPLATE DEFAULT OWNER DEFAULT ENCODING = DEFAULT LOCALE DEFAULT TABLESPACE DEFAULT CONNECTION LIMIT DEFAULT",
            "TABLESPACE pg_default CONNECTION LIMIT -1 ALLOW_CONNECTIONS true IS_TEMPLATE = false STRATEGY 'wal_log'"]
    wrong = ["ENCODING", "ENCODING =", "WITH (ENCODING 'UTF8')", "ENCODING 'UTF8', OWNER postgres",
             "ENCODING 'UTF8' ENCODING 'UTF8'", "OWNER postgres TEMPLATE template0 OWNER postgres", "OWNER current_user"]
    for number, options in enumerate([*fine, *wrong], 1):
        stage.ask("boss", f"CREATE DATABASE o{number} {options}")


def play_blocks(stage):
    """What can't be undone can't be a part of something either."""
    stage.connect("boss", "postgres")
    stage.ask("boss", "BEGIN", "CREATE DATABASE one", "SELECT 1", "CREATE DATABASE one", "ROLLBACK",
              "SELECT 1; CREATE DATABASE one", "CREATE DATABASE one; SELECT 1", "CREATE DATABASE one; CREATE DATABASE two",
              "BEGIN; CREATE DATABASE one OWNER nobody", "ROLLBACK", "PREPARE make AS CREATE DATABASE one")
    stage.connect("nobody", "one")


def play_drop(stage):
    """Nobody loses a database that they are in, and those who have just left don't count."""
    for who, database in [("boss", "postgres"), ("one", "shop"), ("two", "shop")]:
        stage.connect(who, database)
    stage.ask("boss", "DROP DATABASE nothing", "DROP DATABASE IF EXISTS nothing", "DROP DATABASE postgres",
              "DROP DATABASE IF EXISTS postgres", "DROP DATABASE template1", "DROP DATABASE template0 WITH (FORCE)",
              "BEGIN", "DROP DATABASE shop", "ROLLBACK", "SELECT 1; DROP DATABASE nothing", "DROP DATABASE",
              "DROP DATABASE shop WITH FORCE", "DROP DATABASE shop FORCE", "DROP DATABASE shop WITH ()",
              "DROP DATABASE shop WITH (FORCE true)", "DROP DATABASE shop CASCADE", "DROP DATABASE shop, nothing",
              "DROP DATABASE IF NOT EXISTS shop", "DROP DATABASE 'shop'", "DROP DATABASE shop")
    stage.leave("one")
    stage.ask("boss", "DROP DATABASE shop")
    stage.ask("two", "SELECT * FROM item ORDER BY id")
    stage.leave("two")
    stage.ask("boss", "DROP DATABASE shop", "DROP DATABASE shop")
    stage.connect("late", "shop")
    stage.ask("boss", "CREATE DATABASE shop")
    stage.connect("new", "shop")
    stage.ask("new", "SELECT * FROM item", "CREATE TABLE item (id int)", "SELECT * FROM item")
    stage.leave("new")
    stage.ask("boss", "DROP DATABASE IF EXISTS shop", params=())


def play_force(stage):
    """All sessions of the dropped database end, and each hears why."""
    stage.connect("boss", "postgres")
    clients = ["idle", "reader", "writer", "failed"]
    for who in clients:
        stage.connect(who, "shop")
    stage.ask("reader", "BEGIN", "SELECT * FROM item ORDER BY id")
    stage.ask("writer", "BEGIN", "INSERT INTO item VALUES (3, 'table')")
    stage.ask("failed", "BEGIN", "SELECT 1/0")
    stage.ask("boss", "DROP DATABASE shop WITH (FORCE, FORCE)")
    for who in clients:
        stage.end(who)
    stage.connect("late", "shop")
    stage.ask("boss", "CREATE DATABASE shop", "DROP DATABASE shop (FORCE)", "DROP DATABASE IF EXISTS shop (FORCE)")


def play_rename(stage):
    """The rows go with the new name, and the old one is nobody's."""
    for who, database in [("boss", "postgres"), ("one", "shop")]:
        stage.connect(who, database)
    stage.ask("boss", "CREATE DATABASE other", "ALTER DATABASE nothing RENAME TO other", "ALTER DATABASE shop RENAME TO other",
              "ALTER DATABASE shop RENAME TO shop", "ALTER DATABASE shop RENAME TO postgres",
              "ALTER DATABASE postgres RENAME TO other", "ALTER DATABASE shop RENAME TO 'a'", "ALTER DATABASE shop RENAME",
              "ALTER DATABASE IF EXISTS shop RENAME TO a", "ALTER DATABASE shop RENAME TO a, b", "ALTER DATABASE shop RENAME TO new")
    stage.leave("one")
    stage.ask("boss", 'ALTER DATABASE shop RENAME TO "New/Shop"', 'ALTER DATABASE shop RENAME TO "New/Shop"',
              "ALTER DATABASE other RENAME TO shop")
    stage.connect("one", "New/Shop")
    stage.ask("one", "SELECT * FROM item ORDER BY id")
    stage.connect("two", "shop")
    stage.ask("two", "SELECT * FROM item")
    stage.connect("late", "other")
    stage.ask("boss", "ALTER DATABASE shop SET timezone TO 'Etc/UTC'", "ALTER DATABASE shop SET TIME ZONE 'UTC'",
              "ALTER DATABASE nothing SET timezone = 'UTC'", "ALTER DATABASE", "ALTER DATABASE 'shop' SET timezone = 'UTC'")
    stage.leave("two")
    stage.connect("two", "shop")
    stage.ask("two", "SELECT '2026-01-01 00:00:00+00'::timestamptz")


def play_list(stage):
    """`pg_database` has each of them for as long as it is there, by the name that it has now."""
    every = "SELECT datname, datistemplate FROM pg_database WHERE datname <> 'the first' ORDER BY datname"
    one = "SELECT count(*) FROM pg_catalog.pg_database WHERE datname = $1"
    stage.connect("boss", "postgres")
    stage.connect("shop", "shop")
    stage.ask("shop", "BEGIN", every)
    stage.ask("boss", "PREPARE new AS SELECT count(*) FROM pg_database WHERE datname = 'it''s a/b'", "EXECUTE new",
              """CREATE DATABASE "it's a/b" """, "EXECUTE new", 'CREATE DATABASE "É"', "CREATE DATABASE gone")
    stage.ask("shop", every, "COMMIT")
    stage.leave("shop")
    stage.ask("boss", "ALTER DATABASE shop RENAME TO \"SHOP\"", "DROP DATABASE gone", every)
    for name in ("shop", "SHOP", "gone", "it's a/b"):
        stage.ask("boss", one, params=(name,))
    stage.connect("in", "SHOP")
    stage.ask("in", "SELECT datname, encoding, datcollate FROM pg_database WHERE datname = current_database()")


def play_schema_owners(stage):
    """System schemas keep their owner when a second login creates a table."""
    if stage.server.name == "PostgreSQL":
        stage.server.connect(database="shop").rows(
            "CREATE ROLE app_writer LOGIN; GRANT CREATE ON SCHEMA public TO app_writer")
    stage.sessions["writer"] = stage.server.connect(database="shop", user="app_writer")
    stage.ask("writer",
              "SELECT current_user, pg_get_userbyid(10), 'postgres'::regrole::oid",
              "SELECT nspname, pg_get_userbyid(nspowner) FROM pg_namespace "
              "WHERE nspname IN ('public','pg_catalog','information_schema') ORDER BY 1",
              "SELECT rolname, rolcanlogin, pg_get_userbyid(oid) FROM pg_roles "
              "WHERE rolname IN ('app_writer','postgres','pg_database_owner') ORDER BY 1",
              "SELECT usename, usesysid = 'app_writer'::regrole FROM pg_user "
              "WHERE usename IN ('app_writer','postgres') ORDER BY 1",
              "CREATE TABLE owned (id integer)",
              "SELECT relname, pg_get_userbyid(relowner) FROM pg_class "
              "WHERE relname IN ('pg_class','owned') ORDER BY 1")
    stage.leave("writer")


def compare(part, postgres, program):
    """Plays a part on both, shows each difference, and gives whether there was one."""
    stage = Stage(postgres)
    part(stage)
    boss = postgres.connect(seconds=PATIENCE)
    for [name] in boss.rows("SELECT datname FROM pg_database WHERE datname <> 'postgres' AND NOT datistemplate"):
        boss.rows('DROP DATABASE "{}" (FORCE)'.format(name.replace('"', '""')))
    with LemmaDB(program) as server:
        ours = Stage(server)
        part(ours)
    name = part.__name__.removeprefix("play_")
    print(f"{'same   ' if stage.said == ours.said else 'DIFFERS'} {name}, {len(stage.said)} answers", flush=True)
    lines = ["\n".join(it.said).splitlines() for it in (stage, ours)]
    for line in difflib.unified_diff(*lines, "PostgreSQL", "LemmaDB", n=4, lineterm=""):
        print(line, flush=True)
    return stage.said != ours.said


def main():
    parts = {name.removeprefix("play_"): part for name, part in globals().items() if name.startswith("play_")}
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("parts", nargs="*", metavar="PART", help=", ".join(parts))
    parser.add_argument("--program", help="the lemmadb program, which is built if this is left out")
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    args = parser.parse_args()
    if unknown := set(args.parts) - set(parts):
        parser.error(f"there is no part {', '.join(unknown)}")
    program = lemmadb_program(args.program)
    with Postgres(args.bin) as postgres:
        wrong = [name for name in args.parts or parts if compare(parts[name], postgres, program)]
    if wrong:
        sys.exit(f"LemmaDB says something else than PostgreSQL in {', '.join(wrong)}")
    print(f"all {len(args.parts or parts)} parts have PostgreSQL's answers")


if __name__ == "__main__":
    main()
