#!/usr/bin/env python3
"""Cut the power after each step of a server that makes, uses, renames and drops databases, on a simulated disk.

usage: power_databases.py PROGRAM, on Linux with strace

power.py does that with the rows of one database, and says how the disk is simulated. Here a client goes from one
database to the next. Each disk that a power cut could leave has to have what the client was told: which databases there
are, by which names, and all their rows. Of the statement under way it has all or nothing, or a name without a table.
"""
import os
import pickle
import random
import shutil
import signal
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from itertools import islice
from pathlib import Path

from power import CALLS, FLUSHES, Folder, Program, ask, calls
from servers import LemmaDB

ROW = "CREATE TABLE t (id int); INSERT INTO t VALUES ({})"
ROWS = "SELECT id * count(*) FROM t GROUP BY id"  # One that is there twice doesn't give its number.
# Who says what, and what there is then: the name of the first database, and the rows of each one that has a name. It has
# None in the place of the rows if there is no table.
STEPS = [
    ("postgres", "SELECT 1", None, {}),
    ("a", ROW.format(1), "a", {"a": {1}}),
    ("postgres", "CREATE DATABASE b", "a", {"a": {1}, "b": None}),
    ("b", ROW.format(2), "a", {"a": {1}, "b": {2}}),
    ("postgres", "ALTER DATABASE b RENAME TO c", "a", {"a": {1}, "c": {2}}),
    ("a", "ALTER DATABASE a RENAME TO b", "b", {"b": {1}, "c": {2}}),
    ("postgres", "DROP DATABASE c", "b", {"b": {1}}),
    ("postgres", "CREATE DATABASE c", "b", {"b": {1}, "c": None}),
    ("postgres", "DROP DATABASE b", None, {"c": None}),
    ("c", ROW.format(3), None, {"c": {3}}),
    ("d", ROW.format(4), "d", {"c": {3}, "d": {4}}),
    ("postgres", "DROP DATABASE d WITH (FORCE)", None, {"c": {3}}),
    ("postgres", "ALTER DATABASE c RENAME TO d", None, {"d": {3}}),
]


class Traced(LemmaDB):
    """A server under strace, which writes down what it does with files, and what it sends"""

    def words(self):
        self.trace = self.home / "calls"
        # The question mark lets strace go on without a call that this processor doesn't have.
        traced = "trace=" + ",".join("?" + call for call in [*CALLS.split(), "sendto"])
        return ["strace", "-f", "-xx", "-s", "10000000", "-o", self.trace, "-e", traced, *super().words()]

    def play(self):
        """Lets a client say all of it, and gives the calls. The first statement is how `start` finds out that the server
        is there."""
        for database, sql, *_ in STEPS[1:]:
            client = self.connect(database=database)
            client.rows(sql)
            client.close()
        # The lines begin with the number of a thread, and the first one is that of the whole program.
        os.kill(int(self.trace.read_text().split()[0]), signal.SIGKILL)
        self.process.wait()
        return list(calls(self.trace))


class Served(Program):
    """Counts what a client has been told in full. Each statement comes in a session of its own, so its greeting and its
    answer make two."""

    def do(self, call, numbers, texts, flags, result):
        if call == "sendto":
            self.answers += texts[0].count(b"Z\0\0\0\5I")
        elif call != "write" or numbers[0] != 1:
            super().do(call, numbers, texts, flags, result)


def between(before, after):
    """What there can be while a statement leads from one state to the next one"""
    if (before[0] is None) == (after[0] is None):
        return [before, after]
    name = before[0] or after[0]
    return [before, [name, {**after[1], name: None}], after]


def disks(steps, root, forgets=None):
    """The disks to try: what is on them, what there can be, and where that was"""
    chance, disk, seen = random.Random(1), Folder(), set()
    program = Served(root, disk, forgets)
    for step, call in enumerate(steps, 1):
        program.do(*call)
        if call[0] in ("open", "close", "lseek"):
            continue
        done = max(program.answers // 2 - 1, 0)
        can_be = between(*([name, rows] for _, _, name, rows in (STEPS[done], STEPS[min(done + 1, len(STEPS) - 1)])))
        for share in [0, 1, *[0.1, 0.5, 0.9] * 20]:
            files = disk.left(lambda: chance.random() < share).get("data", {})
            if (key := hash(pickle.dumps((done, files)))) not in seen:
                seen.add(key)
                yield files, can_be, f"step {step}, {call[0]} after {STEPS[done][1]}"


def write(folder, files):
    folder.mkdir(exist_ok=True)
    for name, it in files.items():
        write(folder / name, it) if isinstance(it, dict) else (folder / name).write_bytes(it)


def look(program, folder):
    """The name of the first database, and the rows of each one that has a name, or what is wrong"""
    name = (folder / "name").read_text().strip() if (folder / "name").exists() else None
    found = {}
    for it in [folder, *folder.glob("databases/*")]:
        if (it / "log").exists():
            found[name if it == folder else it.name] = ask(program, it, ROWS)
        elif (it / "name").exists():
            return f"the log of {it.name} is lost"
        elif it.exists():
            with tempfile.TemporaryDirectory() as copy:  # since this makes one
                shutil.copytree(it, copy, dirs_exist_ok=True)
                if said := ask(program, copy, ROWS):
                    return f"no new database can begin in {it.name}: {said}"
    # Nobody has used a table by the name `postgres`, and all names reach a database without one.
    if any(found.pop(it, None) is not None for it in (None, "postgres")):
        return "somebody finds a table that isn't theirs"
    return [name, found]


def trouble(program, root, files, can_be, step):
    """What is wrong on this disk, if anything"""
    with tempfile.TemporaryDirectory(dir=root) as folder:
        write(Path(folder), files)
        found = look(program, Path(folder))
    return None if found in can_be else f"{step}: {found} in place of {can_be}"


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    program = Path(sys.argv[1]).resolve()
    with Traced(program) as server:
        steps, home = server.play(), server.home.resolve()
    with tempfile.TemporaryDirectory(dir="/dev/shm") as root, ThreadPoolExecutor(4) as pool:

        def troubles(forgets=None):
            all_disks = disks(steps, home, forgets)
            while some := list(islice(all_disks, 100)):
                yield from pool.map(lambda disk: trouble(program, root, *disk), some)

        found = list(troubles())
        if wrong := [it for it in found if it]:
            sys.exit("\n".join(wrong[:20]) + f"\n{len(wrong)} of {len(found)} disks are wrong.")
        print(f"{len(found)} disks after a power cut have all databases that a client was told of.")
        # As in power.py, a disk that leaves out one kind of flush has to make a difference.
        for kind in FLUSHES:
            if not any(troubles(forgets=kind)):
                sys.exit(f"Without {kind} nothing is lost, so the simulation doesn't see enough.")
            print(f"Without {kind} something is lost, as it should be.")


if __name__ == "__main__":
    main()
