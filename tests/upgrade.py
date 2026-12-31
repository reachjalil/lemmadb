#!/usr/bin/env python3
"""Let an earlier LemmaDB write databases, and go on with them in this one.

usage: upgrade.py OLD [--program PATH] [--seconds N] [--seed N] [--rounds N]
       upgrade.py OLD --keep VERSION

OLD is the program of an earlier release. A round is one seed, and a script of random statements. The old program does
the first half and is killed. Then this one opens a copy of the folder, and both do the second half, with the same
answers. Then the old program opens what this one wrote, and has to find the same rows. At last this one also does what
the old one didn't know, and has a second database in the folder. The old one has to refuse the tables that it can't
read, find the rows of all others, and leave all files as they are.

`--keep` makes the logs that crates/lemmadb/tests/older.rs opens, from what logs/VERSION.sql beside it says.
"""
import argparse
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import replace
from pathlib import Path

from answers import same, text
from random_statements import Step, Writer
from servers import ROOT, LemmaDB, lemmadb_program

LOGS = ROOT / "crates/lemmadb/tests/logs"
# How the codes begin with which an earlier version refuses what it doesn't know, or reads otherwise: by name, as a mistake
# in the words, names or types of the statement, as a date in a form that it can't read, as a wrong value of a setting, or as
# a parameter with too few bytes for its type. The codes for what is wrong with a row aren't here.
UNKNOWN = ("08P01", "0A", "22007", "22023", "25001", "42")
# What this version refuses, as PostgreSQL does, and 0.2.0 took: a parameter that stands for two types, and a fixed value
# that can't be worked out, also if no row needs it.
REFUSED = ("22", "42P08")
# A statement with one of these words can take a number of a sequence, and keeps it if it fails while it runs. Two versions
# can find the same mistake before and after that, or only one of them finds any. The next rows have other numbers then.
COUNTS = ("INSERT", "EXECUTE", "nextval", "DEFAULT")
WHILE_IT_RUNS = ("0A", "22")
UNREADABLE = "can't be read by this version of LemmaDB"


class Side(LemmaDB):
    """A LemmaDB with one session, that can go on with the files of another one."""

    def __init__(self, name, program):
        super().__init__(program)
        self.name = name

    def start(self):
        # This asks for `postgres`. That is a second database as soon as the first one has the name below.
        super().start()
        self.client = self.connect(database="shop")

    def go_on_with(self, files):
        self.kill()
        shutil.rmtree(self.data, ignore_errors=True)
        for path, content in files.items():
            (self.data / path).parent.mkdir(parents=True, exist_ok=True)
            (self.data / path).write_bytes(content)
        self.start()

    def files(self):
        """All that is in the folder, once nobody writes there any more."""
        self.kill()
        return {path.relative_to(self.data): path.read_bytes() for path in self.data.rglob("*") if path.is_file()}

    def ask(self, step):
        answers = self.client.ask(step.sql, step.params, step.binary)
        if "x.indclass" in step.sql and answers[-1].rows:
            # PostgreSQL renumbers some operator classes between releases. Compare what each key uses.
            classes = self.client.rows("SELECT oid, opcmethod, opcname, opcfamily, opcintype, opckeytype FROM pg_opclass")
            by_number = {number: tuple(fields) for number, *fields in classes}
            answer = answers[-1]
            at = next(i for i, column in enumerate(answer.columns) if column[0] == "indclass")
            rows = []
            for row in answer.rows:
                keys = tuple(by_number[number] for number in row[at].split())
                rows.append((*row[:at], keys, *row[at + 1:]))
            answers[-1] = replace(answer, rows=rows)
        return answers

    def content(self):
        """Each table and index with its definition, and the rows. It has an error in the place of what can't be read.

        This is what a new session finds. The last one can have an open transaction, or settings that hide a table."""
        self.client.close()
        self.client = self.connect(database="shop")
        found = {"what there is": self.ask(Step("SELECT kind, name, parent, sql FROM lemma_schema ORDER BY 1, 2"))}
        for kind, name, _, _ in found["what there is"][0].rows:
            if kind == "table":
                found[name] = self.ask(Step(f"SELECT * FROM {name}"))
        return found


class Earlier(Side):
    """Ask the earlier release for the same result where SQL changed between versions."""

    def ask(self, step):
        sql = step.sql
        if "width_bucket(" in sql:
            # Before PostgreSQL 19 a NaN operand raised an error. With the generator's finite bounds
            # it now falls in the same bucket as positive infinity, in either direction.
            sql = re.sub(r"width_bucket\(([a-z][a-z0-9_.]*),",
                         r"width_bucket(CASE WHEN \1 = 'NaN' THEN 'Infinity' ELSE \1 END,", sql)
        return super().ask(replace(step, sql=sql))


def without_words(answers):
    """The answers, with only the code of an error, and not whether a column is one of a table. A later version can say
    both better."""
    return [replace(one, error=one.error and {"C": one.error["C"], "M": ""},
                    columns=one.columns and [(name, kind, False) for name, kind, _ in one.columns]) for one in answers]


def agree(step, old, new):
    return same(step, without_words(old), without_words(new))


def compare(step, old, new, when):
    if not agree(step, old, new):
        said = f"the old one says\n{text(old)}\nthis one says\n{text(new)}"
        sys.exit(f"{when}: {step.sql} {step.params or ''}\n{said}")


def compare_content(old, new, when, excuse=None):
    """Compares all rows, but not those of a table that the old one refuses with these words."""
    if old.keys() != new.keys():
        sys.exit(f"{when}: the old one has {sorted(old)}, and this one {sorted(new)}")
    for name in old:
        [answer] = old[name]
        if not (excuse and answer.error and excuse in answer.error["M"]):
            compare(Step(f"the content of {name}"), old[name], new[name], when)


def has_twin_keys(content):
    """Whether a table has two keys over the same columns. 0.1.0 takes them for one, and then refuses the database."""
    definitions = [row[3] or "" for row in content["what there is"][0].rows]
    keys = [re.findall(r"(?:PRIMARY KEY|UNIQUE) \((.*?)\)", definition) for definition in definitions]
    return any(len(set(columns)) < len(columns) for columns in keys)


def play(seed, old, new):
    """One round, and how many answers were compared in it"""
    # There is one crash here, in the middle. Any other in the script only ends its transaction.
    steps = [Step("ROLLBACK") if step.crash else step for step in Writer(random.Random(seed)).script(80)]
    half, newer, compared, counted = len(steps) // 2, [], 0, False
    shutil.rmtree(old.data, ignore_errors=True)
    old.kill()
    old.start()
    for step in steps[:half]:
        if old.ask(step)[-1].outcome.startswith(UNKNOWN):
            newer.append(step)
    files = old.files()
    old.go_on_with(files)
    new.go_on_with(files)
    compare_content(old.content(), new.content(), f"Seed {seed}, after the old one was killed")
    for step in steps[half:]:
        one = old.ask(step)
        if one[-1].outcome.startswith(UNKNOWN):
            newer.append(step)
            # A transaction that this has failed in the old one has to fail here too. A query of PostgreSQL's catalog that a
            # version doesn't know leaves it open.
            if old.client.status == "E":
                new.ask(Step("SELECT 1 / 0"))
        else:
            answers = new.ask(step)
            refused = answers[-1].outcome.startswith(REFUSED) and answers[-1].outcome != one[-1].outcome
            if refused or counted and not agree(step, one, answers):
                break  # From here on they can have other rows.
            compare(step, one, answers, f"Seed {seed}, after a start with the old log")
            compared += 1
        if one[-1].outcome.startswith(WHILE_IT_RUNS) and any(word in step.sql for word in COUNTS):
            counted = True  # One of them can have counted further than the other.
    content = new.content()
    old.go_on_with(new.files())
    compare_content(old.content(), content, f"Seed {seed}, as the old one opens the folder of this one")
    new.start()
    for step in newer:
        new.ask(step)
    content = new.content()
    # A new statement may be the first to give the database its name. Open the startup probe's
    # database now so its creation cannot look like a change by the older reader.
    probe = new.connect()
    probe.rows("SELECT 1")
    probe.close()
    files = new.files()
    decimal = [name for kind, name, _, _ in content["what there is"][0].rows if kind in ("decimal-index", "decimal-unique")]
    if decimal:
        # This catalog entry prevents older readers from opening the whole database.
        try:
            old.go_on_with(files)
        except SystemExit as error:
            reason = str(error).strip().splitlines()[-1]
            if not any(f'doesn\'t know what "{name}" in the catalog is' in reason for name in decimal):
                raise
        else:
            sys.exit(f"Seed {seed}: the old reader accepted a decimal index")
        after = old.files()
        if after != files:
            sys.exit(f"Seed {seed}: the old reader changed the files with a decimal index")
        new.go_on_with(after)
        compare_content(new.content(), content, f"Seed {seed}, after the old reader refused a decimal index")
        return compared
    if has_twin_keys(content):
        return compared
    old.go_on_with(files)
    compare_content(old.content(), content, f"Seed {seed}, as the old one opens a log with something newer", UNREADABLE)
    if old.files() != files:
        sys.exit(f"Seed {seed}: the old one has changed a folder that it can't read whole")
    return compared


def foreign_keys(old, new):
    """An older reader must refuse the child without damaging either table."""
    new.client.rows("CREATE TABLE parent (id int PRIMARY KEY)")
    new.client.rows("CREATE TABLE child (id int REFERENCES parent)")
    new.client.rows("INSERT INTO parent VALUES (1)")
    new.client.rows("INSERT INTO child VALUES (1)")
    new.client.rows("CREATE TABLE pairs (a int, b int, p int, q int, PRIMARY KEY (a, b))")
    new.client.rows("INSERT INTO pairs VALUES (1, 2, 1, 2)")
    new.client.rows("ALTER TABLE pairs ADD FOREIGN KEY (p, q) REFERENCES pairs ON UPDATE CASCADE")
    new.client.rows("VACUUM")
    # The server's startup probe opens a second database once the first one has a name.
    new.go_on_with(new.files())
    new.client.rows("SELECT * FROM child")
    files = new.files()
    old.go_on_with(files)
    for table in ("child", "pairs"):
        answer = old.ask(Step(f"SELECT * FROM {table}"))[-1]
        if answer.outcome != "0A000" or UNREADABLE not in answer.error["M"]:
            sys.exit(f"The old version did not refuse the foreign key on {table}: {answer}")
    if old.files() != files:
        sys.exit("The old version changed the log with a foreign key")
    new.go_on_with(files)
    if new.ask(Step("DELETE FROM parent"))[-1].outcome != "23503":
        sys.exit("The foreign key was lost after VACUUM or restart")
    new.client.rows("UPDATE pairs SET a = 3")
    if new.client.rows("SELECT p FROM pairs") != [("3",)]:
        sys.exit("The cascade was lost after VACUUM or restart")
    print("The old version refused the foreign keys and the new one still enforces them")


def decimal_indexes(old, new):
    """The extra key has a catalog entry that earlier versions must refuse."""
    with tempfile.TemporaryDirectory() as folder:
        setup = """CREATE TABLE sale (id int, amounts numeric[]);
                   INSERT INTO sale VALUES (1, '{2.00}'), (2, '{2.0}');
                   CREATE INDEX sale_amounts ON sale (amounts)"""
        subprocess.run([new, folder, "-c", setup], check=True, capture_output=True)
        log = Path(folder) / "log"
        before = log.read_bytes()
        query = "SELECT amounts FROM sale WHERE amounts = '{2}' ORDER BY id"
        found = subprocess.run([old, folder, "-c", query], capture_output=True, text=True)
        if not found.returncode or "sale_amounts" not in found.stderr or log.read_bytes() != before:
            sys.exit(f"The old version did not safely refuse the decimal index: {found.stderr}")
        answer = subprocess.run([new, folder, "-c", query], check=True, capture_output=True, text=True)
        if [line.strip() for line in answer.stdout.splitlines() if "{" in line] != ["{2.00}", "{2.0}"]:
            sys.exit(f"The decimal index lost a match or its scale: {answer.stdout}")
    print("The old version refused the decimal index and left the log intact")


def new_catalog_entries(old, new):
    """Old readers must refuse the log without changing it, including when only the parent is queried."""
    cases = [
        ("CREATE TABLE p (n numeric PRIMARY KEY); INSERT INTO p VALUES (1.00)", "p_pkey"),
        ("CREATE TABLE p (n int PRIMARY KEY); CREATE TABLE c (n int REFERENCES p DEFERRABLE)", "deferred-key:"),
        ("CREATE TABLE p (n int); CREATE USER new_login", "role:"),
        ("CREATE TABLE p (n int); CREATE ROLE reader; GRANT SELECT(n) ON p TO reader", "role:"),
        ("CREATE TABLE p (n int); CREATE ROLE reader; CREATE SEQUENCE seq; "
         "GRANT USAGE ON SEQUENCE seq TO reader", "role:"),
        ("CREATE TABLE p (n int); CREATE ROLE reader; GRANT SELECT ON p TO reader", "role:"),
        ("CREATE TABLE p (n int PRIMARY KEY); CREATE TABLE c (n int); "
         "ALTER TABLE c ADD FOREIGN KEY (n) REFERENCES p NOT VALID", "constraint-options:"),
    ]
    for setup, marker in cases:
        with tempfile.TemporaryDirectory() as folder:
            subprocess.run([new, folder, "-c", setup], check=True, capture_output=True)
            log = Path(folder) / "log"
            before = log.read_bytes()
            query = [folder, "-c", "SELECT * FROM p"]
            found = subprocess.run([old, *query], capture_output=True, text=True)
            if not found.returncode or marker not in found.stderr or log.read_bytes() != before:
                sys.exit(f"Earlier reader did not safely refuse {marker}: {found.stderr}")
            subprocess.run([new, *query], check=True, capture_output=True)
    print("Unique decimals, deferred and unvalidated keys and roles survived refusal by the earlier reader")


def keep(old, version):
    """Writes two logs, one without the script's VACUUM and one with it."""
    script = (LOGS / f"{version}.sql").read_text()
    for name, statements in (version, script.replace("\nVACUUM;\n", "\n")), (f"{version}-vacuum", script):
        with tempfile.TemporaryDirectory() as folder:
            subprocess.run([old, folder], input=statements, text=True, check=True, stdout=subprocess.DEVNULL)
            shutil.copyfile(Path(folder) / "log", LOGS / f"{name}.log")
            print(f"wrote {(LOGS / name).relative_to(ROOT)}.log")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("old", type=Path)
    parser.add_argument("--keep", metavar="VERSION")
    parser.add_argument("--program", help="this version's program, which is built if this is left out")
    parser.add_argument("--seconds", type=float, default=30)
    parser.add_argument("--seed", type=int, default=1, help="the first round's seed")
    parser.add_argument("--rounds", type=int, default=10**9)
    args = parser.parse_args()
    if args.keep:
        return keep(args.old.resolve(), args.keep)
    program = lemmadb_program(args.program)
    decimal_indexes(args.old.resolve(), program)
    new_catalog_entries(args.old.resolve(), program)
    until, answers = time.monotonic() + args.seconds, 0
    with Earlier("the old one", args.old.resolve()) as old, Side("this one", program) as new:
        foreign_keys(old, new)
        for seed in range(args.seed, args.seed + args.rounds):
            if time.monotonic() > until:
                break
            answers += play(seed, old, new)
    print(f"{answers} answers are the same, seeds {args.seed} to {seed}")


if __name__ == "__main__":
    main()
