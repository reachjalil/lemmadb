#!/usr/bin/env python3
"""Cut the power after each step of lemmadb's work, on a simulated disk, and see that all it had confirmed is there.

usage: power.py PROGRAM, on Linux with strace

strace writes down what the program asks the system for: which bytes go where, what is flushed, which file gets which
name, and when an answer leaves. From that this makes disks as a power cut could leave them. What was flushed is there.
Of what came later, each sector of 512 bytes, each new length and each new name is there or not, by chance. The program
opens each of these disks, and has to find every row that it had confirmed, and no other but the one under way.

Before that, one flush after another fails, and the program must not take any of them for done.

No real power is cut. A real disk may also lose what it was told to flush, or harm what lies beside a write.
"""
import random
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from itertools import islice
from pathlib import Path

SECTOR = 512
# What a program can do with files. This one doesn't use the calls in the last line, and if it ever does, this stops.
CALLS = ("open openat close lseek write fsync fdatasync ftruncate "
         "rename renameat renameat2 unlink unlinkat mkdir mkdirat "
         "pwrite64 writev pwritev fallocate truncate link linkat symlink symlinkat")
FLUSHES = "fdatasync", "fsync", "fsync of a folder"
# What a power cut has left behind the log before one of the runs
REST = b"the rest"


# ---- The disk

class File:
    """The bytes that the disk surely has, and what came since the last flush: some at a place, or None for the end"""

    def __init__(self):
        self.sure, self.since = b"", []

    def write(self, at, data):
        """Each sector gets to the disk by itself, and so does the new length."""
        end = at + len(data)
        cuts = [at, *range(at - at % SECTOR + SECTOR, end, SECTOR), end]
        self.since += [(end, b""), *((a, data[a - at:b - at]) for a, b in zip(cuts, cuts[1:]))]

    def flush(self):
        self.sure, self.since = self.left(lambda: True), []

    def left(self, is_there):
        """What a power cut leaves, if `is_there` says of each part whether it had got to the disk"""
        disk = bytearray(self.sure)
        for at, data in self.since:
            if is_there():
                disk.extend(bytes(max(0, at - len(disk))))
                disk[at:None if data is None else at + len(data)] = data or b""
        return bytes(disk)


class Folder:
    """The names that the disk surely has, and those that came or went since the last flush. One that went has None."""

    def __init__(self):
        self.now, self.sure, self.since = {}, {}, []

    def change(self, names):
        self.now.update(names)
        self.since.append(names)

    def flush(self):
        self.sure, self.since = dict(self.now), []

    def left(self, is_there):
        names = dict(self.sure)
        for change in self.since:
            if is_there():
                names.update(change)
        return {name: it.left(is_there) for name, it in names.items() if it}


# ---- The program

class Program:
    """Does to the simulated disk what the program did to the real one. `forgets` is a flush that does nothing here."""

    def __init__(self, root, disk, forgets):
        self.folders = {root: disk, **{root / name: it for name, it in disk.now.items()}}
        self.forgets = forgets
        self.open, self.places, self.answers = {}, {}, 0

    def do(self, call, numbers, texts, flags, result):
        file = numbers[0] if numbers else None
        it = self.open.get(file)
        if call == "write":
            if file == 1:
                self.answers += texts[0].count(b"\n")
            elif it:
                it.write(self.places[file], texts[0][:result])
                self.places[file] += result
        elif call == "lseek":
            self.places[file] = result
        elif call == "close":
            self.open.pop(file, None)
        elif call == "ftruncate":
            it.since.append((numbers[1], None))
        elif call in ("fsync", "fdatasync"):
            if it and self.forgets != ("fsync of a folder" if isinstance(it, Folder) else call):
                it.flush()
        else:
            self.do_by_name(call, it, [Path(text.decode()) for text in texts], flags, result)

    def do_by_name(self, call, it, paths, flags, result):
        """The calls that name a file, from the root on or from an open folder. Many of the opened ones aren't on the
        simulated disk."""
        path = paths[0]
        folder = self.folders.get(path.parent) if path.is_absolute() else it
        if call == "open":
            if folder and "O_CREAT" in flags and not folder.now.get(path.name):
                folder.change({path.name: File()})
            self.open[result] = self.folders.get(path) or folder and folder.now[path.name]
            if folder and "O_TRUNC" in flags:
                self.open[result].since.append((0, None))
            self.places[result] = 0
        elif call == "mkdir":
            self.folders[path] = Folder()
            folder.change({path.name: self.folders[path]})
        elif call == "unlink":
            folder.change({path.name: None})
        elif call == "rename" and paths[1].parent == path.parent:
            folder.change({path.name: None, paths[1].name: folder.now[path.name]})
            if path in self.folders:
                self.folders[paths[1]] = self.folders.pop(path)
        else:
            sys.exit(f"The simulation doesn't know what {call} does with {paths}.")


def calls(trace):
    """Each call that worked: its name without the "at" of a newer one, its numbers, texts and flags, and its result"""
    unfinished = {}
    for line in trace.read_text().splitlines():
        # If another thread comes in between, the rest of a call is on a later line. It has happened by then.
        thread, line = line.split(maxsplit=1)
        if line.endswith("<unfinished ...>"):
            unfinished[thread] = line.removesuffix("<unfinished ...>")
        if rest := re.match(r"<\.\.\. \w+ resumed>", line):
            line = unfinished.pop(thread) + line[rest.end():]
        if found := re.match(r"(\w+?)(?:at2?)?\((.*)\) += (\d+)", line):
            texts = [bytes.fromhex(text.replace("\\x", "")) for text in re.findall(r'"([^"]*)"', found[2])]
            others = re.sub(r'"[^"]*"', "", found[2])
            numbers = [int(number) for number in re.findall(r"\b\d+\b", others)]
            yield found[1], numbers, texts, re.findall(r"O_\w+", others), int(found[3])


# ---- What it does

def workload():
    """The runs of the program: its statements, each with the row that it adds or takes away, whether the program is
    killed in the last but one, and what happens to the log before the run."""
    numbers, chance = iter(range(1, 1000)), random.Random(1)

    def insert(*lengths):
        # The last byte of each commit is 0 or 1. So it could be taken for the room behind the log, or for its end mark.
        return [(f"INSERT INTO t VALUES ('{'x' * length}', {row}, {('false', 'true')[row % 2]})", row)
                for length, row in zip(lengths, numbers)]

    table = [("CREATE TABLE t (note text, id int PRIMARY KEY, last bool)", 0)]
    delete = [("DELETE FROM t WHERE id = 2", -2)]
    vacuum, index, drop = ([(sql, 0)] for sql in ("VACUUM", "CREATE INDEX i ON t (last)", "DROP INDEX i"))
    # This reads all rows, also one that a killed program had written and not confirmed. From then on that has to stay.
    look = [("DELETE FROM t WHERE id = 0", 0)]
    return [
        (table + insert(3, 0, 5000, 70_000) + index + delete + insert(*chance.choices(range(1500), k=20)), True, None),
        (look + insert(9) + vacuum + insert(3, 700, 70_000) + drop + insert(9, 2), False, None),
        # The later part of a commit, with nothing where its first part and the end mark belong
        (insert(9, 700, 9), False, lambda log: log.rstrip(b"\0")[:-1] + bytes(500) + REST),
        # A log from before version 0.1 has no head.
        (insert(9, 1000) + vacuum + insert(9), False, lambda log: log[20:]),
    ]


def record(program, root):
    """Runs the program under strace. For each run this gives the rows after each statement, what happened to the log
    before it, and the calls."""
    log, runs, rows = root / "db" / "log", [], None
    for number, (statements, is_killed, change) in enumerate(workload(), 1):
        if change:
            log.write_bytes(change(log.read_bytes()))
        trace = root / f"calls-{number}"
        # Not each processor has all of these calls. The question mark lets strace go on without one.
        traced = "trace=" + ",".join("?" + call for call in CALLS.split())
        # A new database takes one flush, and each statement another one.
        kill = ["-e", f"inject=fdatasync:signal=KILL:when={len(statements)}"] if is_killed else []
        done = subprocess.run(
            ["strace", "-f", "-xx", "-s", "10000000", "-o", trace, "-e", traced, *kill, program, log.parent],
            input="".join(f"{sql};\n" for sql, _ in statements), capture_output=True, text=True)
        if done.returncode != (-9 if is_killed else 0):
            sys.exit(f"{done.stdout}{done.stderr}Run {number} ended with {done.returncode}. The first one is killed at "
                     "a flush and ends with -9, unless there are fewer of them than commits. The others end with 0.")
        contents = [rows]
        # The killed program had written one more commit than it has answered, and not flushed it.
        for _, row in statements[:done.stdout.count("\n") + 1]:
            before = rows or set()
            rows = before | {row} if row > 0 else before - {-row}
            contents.append(rows)
        runs.append((contents, change, trace, is_killed))
    return runs


# ---- A flush that fails

def unheard(program, root):
    """What the program says if it takes a flush that has failed for one that hasn't"""
    statements = [sql for sql, _ in workload()[0][0][:4]]
    # The start of a new database flushes the folder above, the folder, a new log, the folder again and the log. Then each
    # commit has a flush of the other kind, and the first one makes the program's own tables.
    failures = [("fsync", which, 0) for which in range(1, 6)]
    failures += [("fdatasync", which, max(0, which - 2)) for which in range(1, len(statements) + 2)]
    for call, which, answers in failures:
        with tempfile.TemporaryDirectory(dir=root) as folder:
            done = subprocess.run(
                ["strace", "-f", "-o", "/dev/null", "-e", f"inject={call}:error=EIO:when={which}", program, folder],
                input="".join(f"{sql};\n" for sql in statements), capture_output=True, text=True)
        if done.stdout.count("\n") != answers or "Input/output error" not in done.stderr:
            return f"{call} {which} has failed, and the program says:\n{done.stdout}{done.stderr}"
    return None


# ---- What a power cut leaves

def disks(runs, root, forgets=None):
    """The disks to try: what is on them, which rows the table can have there, what has to be in one of the files, and
    where that was"""
    chance, disk, sure, kept = random.Random(1), Folder(), None, b""
    for number, (contents, change, trace, is_killed) in enumerate(runs, 1):
        if change:
            log = disk.now["db"].now["log"]
            log.flush()
            log.sure = change(log.sure)
            kept = REST
        program, seen = Program(root, disk, forgets), set()
        for step, call in enumerate(calls(trace), 1):
            program.do(*call)
            if call[0] in ("open", "close", "lseek"):
                continue
            if program.answers:
                sure = contents[program.answers]
            can_be = [sure, *contents[program.answers:program.answers + 2]]
            for share in [0, 1, *[0.1, 0.5, 0.9] * 60]:
                files = disk.left(lambda: chance.random() < share).get("db", {})
                if (key := hash((program.answers, frozenset(files.items())))) not in seen:
                    seen.add(key)
                    yield files, can_be, kept, f"run {number}, step {step}, {call[0]}"
        if is_killed:
            # Its last flush has failed. The next run reads these bytes all the same, since the system still has them.
            # It has forgotten that the disk doesn't, so another flush alone won't bring them there.
            disk.now["db"].now["log"].since = []


def ask(program, folder, sql):
    """The rows of the table, None if there is no table, and a text if something else is wrong"""
    done = subprocess.run([program, folder, "-c", sql], capture_output=True, text=True)
    if done.returncode == 0:
        return {int(line) for line in done.stdout.splitlines() if line.strip().isdigit()}
    return None if 'relation "t" does not exist' in done.stderr else done.stderr


def trouble(program, root, files, can_be, kept, step):
    """What the program loses on this disk, if anything"""
    if kept and not any(kept in data for data in files.values()):
        return f"{step}: what a start has cut off the log is gone"
    with tempfile.TemporaryDirectory(dir=root) as folder:
        for name, data in files.items():
            (Path(folder) / name).write_bytes(data)
        rows = ask(program, folder, "SELECT id FROM t")
        if rows not in can_be:
            return f"{step}: {rows} in place of {can_be}"
        # From there it goes on, and the next start finds that too.
        if rows is not None:
            added = ask(program, folder, "INSERT INTO t VALUES ('new', 1000, false); SELECT id FROM t")
            if not added == rows | {1000} == ask(program, folder, "SELECT id FROM t"):
                return f"{step}: it doesn't go on with {rows}"
    return None


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    program = Path(sys.argv[1]).resolve()
    # All files are in memory, since the program flushes thousands of times.
    with tempfile.TemporaryDirectory(dir="/dev/shm") as root, ThreadPoolExecutor(4) as pool:
        root = Path(root)
        if said := unheard(program, root):
            sys.exit(said)
        print("Whoever waits for a flush that fails hears of it, and nothing is confirmed after it.")
        runs = record(program, root)

        def troubles(forgets=None):
            all_disks = disks(runs, root, forgets)
            while some := list(islice(all_disks, 100)):
                yield from pool.map(lambda disk: trouble(program, root, *disk), some)

        found = list(troubles())
        if lost := [it for it in found if it]:
            sys.exit("\n".join(lost[:20]) + f"\n{len(lost)} of {len(found)} disks have lost something.")
        print(f"{len(found)} disks after a power cut have all that was confirmed.")
        # The same on a disk that leaves out one kind of flush. If that made no difference, all this would show nothing.
        for kind in FLUSHES:
            if not any(troubles(forgets=kind)):
                sys.exit(f"Without {kind} nothing is lost, so the simulation doesn't see enough.")
            print(f"Without {kind} something is lost, as it should be.")


if __name__ == "__main__":
    main()
