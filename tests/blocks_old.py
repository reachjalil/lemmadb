#!/usr/bin/env python3
"""Cut the power under a real file system at any moment, and see that all is there that LemmaDB's clients were told.

usage: sudo python3 tests/power_blocks.py PROGRAM [FILE SYSTEM ...]
It needs Linux, Python 3.10, a C compiler, /dev/nbd0 to /dev/nbd3, mkfs for ext4, XFS and Btrfs, and seven minutes.

Linux gets a disk in this program's memory, with a file system and a database on it. The program notes each write and
each flush of the file system, and each answer to a client. After each of these it makes disks as a power cut could
leave them: with all that was flushed, and by chance any sectors of what came later. Linux mounts them, and LemmaDB has
to find all that clients were told, and besides only what was under way. From one of these disks the clients go on.

Then each flush of LemmaDB is left out once. If a client is told something right after a flush of the log, and no disk
shows that it was left out, this test sees too little, and fails.

tests/power.py does this without a file system. Neither shows what a disk loses that says it has flushed something and
hasn't, or that harms what lies beside a write. Nothing here is about the file system of a Mac or about real hardware.
"""
import fcntl
import os
import random
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from collections import defaultdict, namedtuple
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from contextlib import contextmanager, suppress
from functools import partial
from itertools import chain, count
from pathlib import Path

from client import Lost
from power import REST, SECTOR, ask
from power_databases import ROW, STEPS, between, look
from servers import ENVIRONMENT, LemmaDB

# Each file system: what comes after `mkfs.`, and what after `mount -t`
KINDS = {"ext4": ("ext4 -F", "ext4"), "ext4-writeback": ("ext4 -F", "ext4 -o data=writeback"),
         "xfs": ("xfs -f", "xfs"), "btrfs": ("btrfs -f", "btrfs")}
run = partial(subprocess.run, check=True)


class Write(dict):
    """Sectors with their numbers. After the event with the number `sure` they can't be lost any more."""
    sure = float("inf")


class Disk:
    """What Linux has as /dev/nbdN. `sectors` is what is on it by now, and where it has none, there are zeros. `events`
    has each write, None whenever a flush is over, and what the clients say and hear."""

    def __init__(self, number, kind, folder):
        (self.make, self.mount), self.path, self.folder = KINDS[kind], f"/dev/nbd{number}", folder
        self.sectors, self.events, self.answered, self.slow = {}, [], [], 0
        self.lock, self.device = threading.RLock(), os.open(self.path, os.O_RDWR)
        # Otherwise udev would read the disk whenever it changes.
        fcntl.flock(self.device, fcntl.LOCK_EX)
        self.socket, theirs = socket.socketpair()
        # NBD_SET_BLKSIZE, _SIZE_BLOCKS for 512 MiB, _FLAGS for flushes and for writes with a flush (FUA), and _SOCK
        for what, value in (0xAB01, SECTOR), (0xAB07, 1 << 20), (0xAB0A, 1 | 4 | 8), (0xAB00, theirs.fileno()):
            fcntl.ioctl(self.device, what, value)
        # NBD_DO_IT. Any signal would end it, and the disk with it, and a process of its own gets none of ours.
        subprocess.Popen([sys.executable, "-c", "import fcntl; fcntl.ioctl(0, 0xAB03)"], stdin=self.device)
        threading.Thread(target=self.serve, daemon=True).start()
        while Path(f"/sys/block/nbd{number}/size").read_text() == "0\n":
            time.sleep(0.001)

    def serve(self):
        """Does what Linux asks. A flush is for the writes that had their answer when it came."""
        requests, pool, zeros = self.socket.makefile("rb"), ThreadPoolExecutor(32), bytes(SECTOR)
        while head := requests.read(28):
            _, flags, kind, name, at, size = struct.unpack("!IHH8sQI", head)
            data = requests.read(size) if kind == 1 else b""
            written = [Write({(at + n) // SECTOR: data[n:n + SECTOR] for n in range(0, size, SECTOR)})] if data else []
            with self.lock:
                if kind == 0:
                    sectors = range(at // SECTOR, (at + size) // SECTOR)
                    self.answer(name, b"".join([self.sectors.get(it, zeros) for it in sectors]))
                    continue
                for it in written:
                    self.sectors.update(it)
                self.events += written
                work = partial(self.finish, name, written, written * (flags & 1) if written else self.answered)
                pool.submit(work) if self.slow else work()

    def finish(self, name, written, flushed):
        time.sleep(random.random() * self.slow)
        with self.lock:
            if flushed or not written:
                self.events.append(None)
            for it in flushed:
                it.sure = min(it.sure, len(self.events))
            self.answered = [it for it in self.answered + written if it.sure > len(self.events)]
            self.answer(name)

    def answer(self, name, data=b""):
        self.socket.sendall(struct.pack("!II8s", 0x67446698, 0, name) + data)

    @contextmanager
    def mounted(self, sectors, slow=0):
        """The database's folder on a disk with these sectors. If writes are `slow`, several are under way at once."""
        self.sectors, self.events, self.answered, self.slow = dict(sectors), [], [], slow
        run(f"mount -t {self.mount} {self.path} {self.folder}".split())
        try:
            yield self.folder / "data"
        finally:
            run(["umount", self.folder])
            # BLKFLSBUF, since the next mount can be that of another disk
            fcntl.ioctl(self.device, 0x1261)


# A client says something in SQL, and from then on `who` can have each of these states, too. Or it is told that this is
# done, and there is the first state for sure. By then the program had asked for so many flushes.
Said = namedtuple("Said", "who states sql is_told flushes")


def disks(sure, events, can, chance, first):
    """The disks to try: after which event from the first one on, what is on them, and what a client may find there"""
    sure, can, late = dict(sure), dict(can), []
    for now, event in enumerate(events):
        # A write can have got to the disk, a flush makes that sure, and an answer has to be true from then on.
        shares = [int(isinstance(event, Write)), chance.choice([0.1, 0.5, 0.9])]
        if isinstance(event, Write):
            late.append(event)
        elif event and event.is_told:
            assert event.states[0] in can[event.who], f"without a cut {event.states[0]} in place of {can[event.who]}"
            can[event.who], shares = event.states[:1], [0, 1, *shares[1:]]
        elif event:
            can[event.who], shares = [*can.get(event.who, []), *event.states], []
        while late and late[0].sure <= now + 1:
            sure.update(late.pop(0))
        for share in [] if now < first else shares if late else shares[:1]:
            sectors = dict(sure)
            for it in late:
                # In the first MiB, ext4 and Btrfs have a block that they can't mount without, and one checksum for more
                # than a sector of it. No program can help that, so there 4096 bytes come as a whole.
                luck = defaultdict(chance.random)
                sectors.update((at, data) for at, data in it.items()
                               if it.sure <= now + 1 or luck[at if at >= 2048 else at // 8] < share)
            yield now, sectors, can


class Server(LemmaDB):
    """LemmaDB in a folder of the disk, with tests/leave_out.c in front of it. `events` gets what the clients say."""

    def __init__(self, program, folder, events):
        super().__init__(program)
        self.folder, self.events = folder, events
        self.notes, self.end = Path(ENVIRONMENT["FLUSHES"]), Path(ENVIRONMENT["KILL"])
        self.notes.write_text("")

    def note(self, who, states, sql, is_told=False):
        self.events.append(Said(who, states, sql, is_told, self.notes.stat().st_size // 256))

    def start(self):
        self.kill()
        self.data = self.folder
        self.end.unlink(missing_ok=True)
        self.note("nobody", [], "a start")
        super().start()

    def say(self, who, sql, states, client=None, **where):
        """Somebody says something that leads to the first of these states. On the way there can be the others."""
        self.note(who, states, sql)
        (client or self.connect(**where)).rows(sql)
        self.note(who, states, sql, True)


# A row that isn't as it was written gets a number that nobody knows.
ROWS = "SELECT CASE WHEN note = repeat(id || ' ', size) AND is_last = (id % 3 = 0) THEN id ELSE 1000000000 END FROM t"
OLD = "CREATE TABLE IF NOT EXISTS old (note text); INSERT INTO old VALUES (repeat('x', {})); DELETE FROM old"
CHANGES = ["CREATE INDEX IF NOT EXISTS i ON t (size)", "VACUUM", "DROP INDEX i"] * 3
NUMBERS = count(1)


def by_session(rows):
    """The rows of each session, or what is wrong"""
    return {who: rows if isinstance(rows, str) else {it for it in rows or () if it // 2 % 8 == who} for who in range(8)}


def write_rows(server, who, mine, seed):
    """A session. Each of its transactions adds two rows and takes one away."""
    client, chance = server.connect(), random.Random(seed)
    for _ in range(10):
        id, gone = next(NUMBERS) * 16 + who * 2, chance.choice([*mine, 0])
        sizes = chance.choices([chance.randrange(300), 1000, 14_000, 60_000], [40, 4, 2, 1], k=2)
        # So the last byte of a commit is 0 or 1, and could be taken for the room behind it or for its end mark.
        new = ", ".join(f"({it}, {size}, repeat('{it} ', {size}), {it % 3 == 0})" for it, size in enumerate(sizes, id))
        mine = mine - {gone} | {id, id + 1}
        server.say(who, f"BEGIN; DELETE FROM t WHERE id = {gone}; INSERT INTO t VALUES {new}; COMMIT", [mine], client)


def rows(server, found, chance, first="", others=()):
    """Rows from one session, and then from four at once, while somebody says the `others`. The program is killed as it
    wants to flush something, and starts again, and all this happens once more."""
    server.connect().rows(first)
    for _ in range(2):
        server.connect().rows("CREATE TABLE IF NOT EXISTS t (id int PRIMARY KEY, size int, note text, is_last bool)")
        write_rows(server, 1, found[1], chance.random())
        with ThreadPoolExecutor() as pool:
            work = [pool.submit(write_rows, server, who, found[who], chance.random()) for who in range(2, 6)]
            for sql in others:
                server.connect().rows(sql)
            time.sleep(chance.random() / 20)
            server.end.touch()
        for it in work:
            with suppress(Lost, OSError):
                it.result()
        server.start()
        found = by_session({int(id) for id, in server.connect().rows(ROWS)})
        for who, state in found.items():
            server.note(who, [state], ROWS, True)
    assert (server.data / "log").stat().st_size < 32 << 20, "the long log wasn't rewritten"


# As in power_databases.py: who says what, and then the name of the first database, and the rows of each one. The last
# step leads back to the first.
CIRCLE = [*STEPS, ("postgres", "DROP DATABASE d", None, {}), ("e", ROW.format(5), "e", {"e": {5}}),
          ("e", "INSERT INTO t VALUES (6)", "e", {"e": {5, 6}}), ("e", "VACUUM", "e", {"e": {5, 6}}),
          ("e", "INSERT INTO t VALUES (7)", "e", {"e": {5, 6, 7}}),
          ("e", "INSERT INTO t VALUES (8)", "e", {"e": {5, 6, 7, 8}}), ("postgres", "DROP DATABASE e", None, {})]


def databases(server, found, _):
    """One client after the other makes, uses, renames and drops databases, once around from what is there."""
    states = [[name, rows] for *_, name, rows in CIRCLE]
    at = next(n for n in count(1) if found["databases"] in between(*states[n - 1:n + 1])[1:])
    for n in [*range(at, len(CIRCLE)), *range(1, at)]:
        (database, sql, *_), can_be = CIRCLE[n], between(*states[n - 1:n + 1])
        if "(8)" in sql:
            # The program is killed between a write and its flush. If the next one shows that row, it has to stay.
            server.end.touch()
            with suppress(Lost, OSError):
                server.say("databases", sql, can_be, database=database)
            server.start()
            server.say("databases", "DELETE FROM t WHERE id = 0", can_be, database=database)
            server.kill()
            # What a power cut can leave of one more commit: its end, and not its beginning. A start puts that aside.
            with open(server.data / "log", "r+b") as log:
                log.seek(len(log.read().rstrip(b"\0")) + SECTOR)
                log.write(REST)
            server.note("rest", [True], "a torn commit")
            server.start()
            server.note("rest", [True], "a start", True)
        else:
            server.say("databases", sql, can_be, database=database)


# Each history: what happens before each power cut. In the third one most of a long log is old, so it is rewritten.
HISTORIES = {"rows": [rows] * 2, "rewrites": [partial(rows, others=CHANGES)] * 2,
             "long": [partial(rows, first=OLD.format(66_000_000), others=[OLD.format(2_000_000)])],
             "databases": [databases] * 2}


def find(program, folder, history):
    """All that somebody finds on a disk"""
    if history != "databases":
        return by_session(ask(program, folder, ROWS))
    return {"databases": look(program, folder), "rest": any(REST in it.read_bytes() for it in folder.glob("log*"))}


TOLD = {}


def play(disk, program, history, leave_out=0):
    """Plays a history, and tries the disks that a power cut could leave: without a flush, those from that statement
    until soon after the next answer. Gives how many, what is wrong with them, all flushes, and what was said."""
    chance, tried, wrong, calls = random.Random(history + os.environ.get('SEED', '')), 0, [], []
    ENVIRONMENT["LEAVE_OUT"], disk.sectors = str(leave_out), {}
    run(f"mkfs.{disk.make} -q {disk.path}".split())
    sectors = {at: data for at, data in disk.sectors.items() if data != bytes(SECTOR)}
    found = {**by_session(None), "databases": [None, {}], "rest": False}
    for part in HISTORIES[history][:1 if leave_out else None]:
        can = {who: [state] for who, state in found.items()}
        with disk.mounted(sectors, 1 / 2000) as folder, Server(program, folder, disk.events) as server:
            part(server, found, chance)
            calls = calls or [line.split() for line in server.notes.read_text().splitlines()]
        events, goes_on = disk.events, chance.randrange(len(disk.events))
        said, first, last = [(n, it) for n, it in enumerate(events) if isinstance(it, Said)], 0, None
        if leave_out:
            first = max(n for n, it in said if it.flushes < leave_out)
            last = min(n for n, it in said if it.is_told and it.flushes >= leave_out) + 12
        before = None
        for now, on_it, can_be in disks(sectors, events[:last], can, chance, first):
            is_first, before = now != before, now
            if history == "long" and chance.random() < 0.9:
                continue  # since a start on a long log takes time
            with disk.mounted(on_it) as folder:
                seen = find(program, folder, history)
            tried += 1
            bad = {who: it for who, it in seen.items() if it not in can_be.get(who, [])}
            if is_first and events[now] and isinstance(events[now], Said) and re.search('COMMIT|INSERT|DATABASE', events[now].sql):
                counts = TOLD.setdefault(history, [0, 0])
                counts[0] += 1
                counts[1] += bool(bad)
            if bad:
                sql = next(it.sql for n, it in reversed(said) if n <= now)
                wrong.append(f"event {now} in {sql}: {bad} in place of {[can_be.get(who) for who in bad]}")
            elif now <= goes_on:
                sectors, found = on_it, seen
    return tried, wrong, calls, [it for n, it in said if n >= first]


def file_system(program, number, kind):
    """Plays all histories on this file system, and the last one without each of its flushes. Gives what is wrong."""
    with tempfile.TemporaryDirectory() as home:
        ENVIRONMENT.update({name: f"{home}/{name}" for name in ("LD_PRELOAD", "FLUSHES", "KILL")})
        run(["cc", "-shared", "-fPIC", "-o", ENVIRONMENT["LD_PRELOAD"], Path(__file__).parent / "leave_out_old.c"])
        disk, failed = Disk(number, kind, Path(tempfile.mkdtemp(dir=home))), []
        for history in HISTORIES:
            tried, wrong, calls, _ = play(disk, program, history)
            print(f"{kind}, {history}: {len(wrong)} of {tried} disks are wrong, and of {TOLD.get(history)} commits that were told, "
                  "so many were missing right after", flush=True)
            failed += [f"{kind}, {history}, {it}" for it in wrong[:5]]
        for n, (call, path) in enumerate(calls if 'ONLY' not in os.environ else [], 1):
            if path == home:
                continue  # The first start also flushes the folder around the disk, which isn't on it.
            tried, wrong, _, said = play(disk, program, history, n)
            flush = f"{kind}, without {call} of {path.removeprefix(str(disk.folder)) or '/'} in {said[0].sql}"
            print(f"{flush}: {len(wrong)} of {tried} disks are wrong", flush=True)
            if call == "fdatasync" and not wrong and any(it.is_told and it.flushes == n for it in said):
                failed.append(f"{flush}: a client was told of this commit next, and no disk shows that it can be lost")
    return failed


if __name__ == "__main__":
    program, *kinds = sys.argv[1:] or sys.exit(__doc__)
    run(["modprobe", "nbd"])
    with ProcessPoolExecutor() as pool:
        wrong = pool.map(partial(file_system, Path(program).resolve()), count(), kinds or KINDS)
        sys.exit("\n".join(chain(*wrong)) or 0)
