#!/usr/bin/env python3
"""Cut the power under a real file system at any moment, and see that all is there that LemmaDB's clients were told.

usage: sudo python3 tests/power_blocks.py PROGRAM [FILE SYSTEM ...]
It needs Linux, Python 3.10, a C compiler, /dev/nbd0 to /dev/nbd3, mkfs for ext4, XFS and Btrfs, and ten minutes.

Linux gets a disk in this program's memory, with a file system and a database on it. The program notes each write and
each flush of the file system, and when each answer leaves LemmaDB. After each of these it makes disks as a power cut
could leave them: with all that was flushed, and by chance any part of what came later, in whole writes, in pieces of 4096
bytes or in sectors of 512. Linux mounts them, and LemmaDB has to find all that clients were told, and besides only what
was under way. Now and then the power is cut again while it starts, or right after. From one of the disks the clients go
on to a second cut.

Then each flush of LemmaDB is left out once. If a client is told something right after a flush of the log, and no disk
shows that it was left out, this test sees too little, and fails.

tests/power.py does this without a file system. Neither shows what a disk loses that says it has flushed something and
hasn't, or that harms what lies beside a write. Nothing here is about the file system of a Mac or about real hardware.
"""
import fcntl
import heapq
import os
import random
import select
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
from itertools import chain, count, islice
from operator import itemgetter
from pathlib import Path

from client import Lost
from power import REST, SECTOR, ask
from power_databases import ROW, STEPS, between, look
from servers import ENVIRONMENT, LemmaDB

# Each file system: what comes after `mkfs.`, and what after `mount -t`
KINDS = {"ext4": ("ext4 -F", "ext4"), "ext4-writeback": ("ext4 -F", "ext4 -o data=writeback"),
         "xfs": ("xfs -f", "xfs"), "btrfs": ("btrfs -f", "btrfs")}
NUMBERS = count(1)
run, now = partial(subprocess.run, check=True), time.monotonic_ns


class Write(dict):
    """Sectors with their numbers. From the time `sure` on they can't be lost any more."""
    sure = float("inf")


class Disk:
    """What Linux has as /dev/nbdN. `sectors` is what is on it by now, and where it has none, there are zeros. `events`
    has a time and what happened then: a write came, a flush was over (None), or a client said or heard something."""

    def __init__(self, number, kind, folder):
        (self.make, self.mount), self.path, self.folder = KINDS[kind], f"/dev/nbd{number}", folder
        self.sectors, self.events, self.slow, self.device = {}, [], 0, os.open(self.path, os.O_RDWR)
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
        """Does what Linux asks. A flush is for the writes that had their answer when it was sent, so no write gets one
        as long as there is something to read."""
        due, answered, zeros = [], [], bytes(SECTOR)
        while True:
            wait = max(0, due[0][0] - now()) / 1e9 if due else None
            if not select.select([self.socket], [], [], wait)[0]:
                _, name, written, flushed = heapq.heappop(due)
                end = now()
                for it in flushed:
                    it.sure = min(it.sure, end)
                if flushed or not written:
                    self.events.append((end, None))
                answered = [it for it in answered + written if it.sure > end]
                self.answer(name)
            elif head := self.socket.recv(28, socket.MSG_WAITALL):
                _, flags, kind, name, at, size = struct.unpack("!IHH8sQI", head)
                if kind == 0:
                    places = range(at // SECTOR, (at + size) // SECTOR)
                    self.answer(name, b"".join([self.sectors.get(it, zeros) for it in places]))
                    continue
                data, written = self.socket.recv(size, socket.MSG_WAITALL) if kind == 1 else b"", []
                if data:
                    written = [Write({(at + n) // SECTOR: data[n:n + SECTOR] for n in range(0, size, SECTOR)})]
                    self.sectors.update(written[0])
                    self.events.append((now(), written[0]))
                flushed = answered if not data else written if flags & 1 else []
                heapq.heappush(due, (now() + random.random() * self.slow, name, written, flushed))
            else:
                return

    def answer(self, name, data=b""):
        self.socket.sendall(struct.pack("!II8s", 0x67446698, 0, name) + data)

    @contextmanager
    def mounted(self, sectors, slow=0):
        """The database's folder on a disk with these sectors. If writes are `slow`, several are under way at once."""
        self.sectors, self.events, self.slow = dict(sectors), [], slow
        run(f"mount -t {self.mount} {self.path} {self.folder}".split())
        try:
            yield self.folder / "data"
        finally:
            run(["umount", self.folder])
            # BLKFLSBUF, since the next mount can be that of another disk
            fcntl.ioctl(self.device, 0x1261)


# What clients say and hear. `can` has the states that there can be next, for each of those who write or for what they
# change. If somebody `is_told` of a state, those before it can't come back.
Said = namedtuple("Said", "can sql is_told")


def disks(sure, events, can, chance, first=0):
    """The disks to try: after which event from the first one on, what is on them, and what a client may find there"""
    sure, can, late = dict(sure), dict(can), []
    for n, (at, event) in enumerate(events):
        # A write can have got to the disk, a flush makes that sure, and an answer has to be true from then on.
        shares = [int(isinstance(event, Write)), chance.choice([0.1, 0.5, 0.9])]
        if isinstance(event, Write):
            late.append(event)
        elif event:
            for who, states in event.can.items():
                if not event.is_told:
                    can[who] = [*can.get(who, []), *states]
                elif states[0] in can[who]:  # Another answer can have overtaken that of somebody who only reads.
                    can[who] = can[who][can[who].index(states[0]):]
            shares *= event.is_told
        while late and late[0].sure <= at:
            sure.update(late.pop(0))
        for share in [] if n < first else shares if late else shares[:1]:
            sectors, piece = dict(sure), chance.choice([1, 8, 1 << 20])
            for it in late:
                # ext4 and Btrfs have a block at the beginning that they can't mount without, and one checksum for more
                # than a sector of it. No program can help that, so there 4096 bytes come as a whole.
                luck = defaultdict(chance.random)
                sectors.update((place, data) for place, data in it.items()
                               if it.sure <= at or luck[place // (max(8, piece) if place < 136 else piece)] < share)
            yield n, sectors, can


def notes(name):
    """What tests/leave_out.c wrote down: for each flush its call, its path and its time, and for each answer a port"""
    lines = map(str.split, Path(ENVIRONMENT[name]).read_text().splitlines())
    return [(call, about, int(at)) for call, about, at in lines]


class Server(LemmaDB):
    """LemmaDB in a folder of the disk, with tests/leave_out.c in front of it. `events` gets what the clients say."""

    def __init__(self, program, folder, events):
        super().__init__(program)
        self.folder, self.events, self.end = folder, events, Path(ENVIRONMENT["KILL"])
        for name in "FLUSHES", "ANSWERS":
            Path(ENVIRONMENT[name]).write_text("")

    def start(self):
        self.kill()
        self.data = self.folder
        self.end.unlink(missing_ok=True)
        self.note({}, "a start")
        super().start()

    def note(self, can, sql):
        self.events.append((now(), Said(can, sql, False)))

    def tell(self, can, sql, client):
        """Somebody is told of these states. That is so as soon as the answer leaves the program, before it is read."""
        port = str(client.socket.getsockname()[1])
        left = max(at for _, to, at in notes("ANSWERS") if to == port)
        self.events.append((left, Said(can, sql, True)))

    def say(self, can, sql, client=None, **where):
        """Somebody says something that leads to the last of these states. On the way there can be the others."""
        self.note(can, sql)
        client = client or self.connect(**where)
        client.rows(sql)
        self.tell({who: states[-1:] for who, states in can.items()}, sql, client)

    def read(self, client):
        found = by_session({int(id) for id, in client.rows(ROWS)})
        self.tell({who: [state] for who, state in found.items()}, "a query", client)
        return found


# A row that isn't as it was written gets a number that nobody knows. The index and the table have one, too.
ROWS = """SELECT CASE WHEN note = repeat(id || ' ', size) AND is_last = (id % 3 = 0) THEN id ELSE 1000000000 END FROM t
          UNION ALL SELECT 12 FROM pg_class WHERE relname = 'i' UNION ALL SELECT 14"""
TABLE = {7: [{14}]}, "CREATE TABLE IF NOT EXISTS t (id int PRIMARY KEY, size int, note text, is_last bool)"
CHANGES = [({6: [{12}]}, "CREATE INDEX IF NOT EXISTS i ON t (size)"), ({6: [{12}]}, "VACUUM"), ({6: [set()]}, "DROP INDEX i")]


def old(size):
    """What makes the log so many times 3 bytes longer, and leaves nothing"""
    return {0: [set()]}, f"INSERT INTO t VALUES (16, {size}, repeat('16 ', {size}), false); DELETE FROM t WHERE id = 16"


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
        server.say({who: [mine]}, f"BEGIN; DELETE FROM t WHERE id = {gone}; INSERT INTO t VALUES {new}; COMMIT", client)


def read_rows(server):
    """A session that only reads. What it has seen has to stay, too."""
    client = server.connect()
    while not server.end.exists():
        server.read(client)
        time.sleep(0.005)


def rows(server, found, chance, first=(TABLE,), others=()):
    """Rows from one session, and then from four at once, while others read and say the `others`. The program is killed
    as it wants to flush something, and starts again, and all this happens once more."""
    for can, sql in first:
        server.say(can, sql)
    for _ in range(2):
        write_rows(server, 1, found[1], chance.random())
        with ThreadPoolExecutor() as pool:
            work = [pool.submit(write_rows, server, who, found[who], chance.random()) for who in range(2, 6)]
            work.append(pool.submit(read_rows, server))
            for can, sql in others:
                server.say(can, sql)
            time.sleep(chance.random() / 20)
            server.end.touch()
        for it in work:
            with suppress(Lost, OSError):
                it.result()
        server.start()
        found = server.read(server.connect())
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
    at = next(n for n in count(1) if found["databases"] in between(*states[n - 1:n + 1])[:-1])
    for n in [*range(at, len(CIRCLE)), *range(1, at)]:
        (database, sql, *_), before, after = CIRCLE[n], *states[n - 1:n + 1]
        # Only one that comes or goes can be without its name for a moment.
        can = {"databases": between(before, after), "names": [[], *([it] for it in before[1].keys() ^ after[1].keys()), []]}
        if "(8)" in sql:
            # The program is killed between a write and its flush. If the next one shows that row, it has to stay.
            server.end.touch()
            with suppress(Lost, OSError):
                server.say(can, sql, database=database)
            server.start()
            server.say(can, "DELETE FROM t WHERE id = 0", database=database)
            server.kill()
            # What a power cut can leave of one more commit: its end, and not its beginning. A start puts that aside.
            with open(server.data / "log", "r+b") as log:
                log.seek(len(log.read().rstrip(b"\0")) + SECTOR)
                log.write(REST)
            can = {"rest": [True]}
            server.note(can, "a torn commit")
            server.start()
            server.tell(can, "a start", server.connect())
        else:
            server.say(can, sql, database=database)


# Each history: what happens before each power cut. In the third one most of a long log is old, so it is rewritten.
HISTORIES = {"rows": [rows] * 2, "rewrites": [partial(rows, others=CHANGES * 3)] * 2,
             "long": [partial(rows, first=[TABLE, old(22_000_000)], others=[old(700_000)])], "databases": [databases] * 2}


def start(disk, program, history, sectors, can_be):
    """What LemmaDB finds on this disk, what is wrong with that, and all that happens meanwhile"""
    with disk.mounted(sectors) as folder:
        if history == "databases":
            names = [it.parent for it in folder.glob("databases/*/name") if it.read_text() != it.parent.name + "\n"]
            found = {"databases": look(program, folder), "names": [it.name for it in names],
                     "rest": any(REST in it.read_bytes() for it in folder.glob("log*"))}
        else:
            found = by_session(ask(program, folder, ROWS))
        events = [*disk.events, (now(), Said({who: [state] for who, state in found.items()}, "a start", True))]
    bad = {who: it for who, it in found.items() if it not in can_be.get(who, [])}
    return found, bad and f"{bad} in place of {[can_be.get(who) for who in bad]}", events


def play(disk, program, history, leave_out=0):
    """Plays a history, and tries the disks that a power cut could leave: without a flush, those from that statement
    until soon after the next answer. Gives how many, what is wrong with them, and all flushes. And of the one that was
    left out, what was said before it, and whether a client was told something before the next one."""
    look_at, chance, tried, wrong = partial(start, disk, program, history), random.Random(), 0, []
    ENVIRONMENT["LEAVE_OUT"], disk.sectors = str(leave_out), {}
    run(f"mkfs.{disk.make} -q {disk.path}".split())
    sectors = {at: data for at, data in disk.sectors.items() if data != bytes(SECTOR)}
    found = {**by_session(None), "databases": [None, {}], "names": [], "rest": False}
    for part in HISTORIES[history][:1 if leave_out else None]:
        can, first, last, is_told = {who: [state] for who, state in found.items()}, 0, None, False
        with disk.mounted(sectors, 1e9 / 2000) as folder, Server(program, folder, disk.events) as server:
            part(server, found, chance)
        flushes, events = notes("FLUSHES"), sorted(disk.events, key=itemgetter(0))
        said = [n for n, (_, it) in enumerate(events) if isinstance(it, Said)]
        if leave_out:
            then, *later = [at for *_, at in flushes[leave_out - 1:]]
            first = max(n for n in said if events[n][0] < then)
            last = min(n for n in said if events[n][1].is_told and events[n][0] > then)
            is_told, last = not later or events[last][0] < later[0], last + 12
        goes_on = chance.randrange(len(events))
        for n, on_it, can_be in disks(sectors, events[:last], can, chance, first):
            if history == "long" and chance.random() < 0.9:
                continue  # since a start on a long log takes time
            seen, bad, again = look_at(on_it, can_be)
            tried += 1
            if not (bad or leave_out) and chance.random() < 0.2:
                # The power is cut once more, while LemmaDB starts or right after that.
                at = chance.choice([chance.randrange(len(again)), len(again) - 1])
                for _, *second in islice(disks(on_it, again, can_be, chance, at), 2):
                    bad, tried = bad or look_at(*second)[1], tried + 1
            if bad:
                sql = next((events[it][1].sql for it in reversed(said) if it <= n), "the mount")
                wrong.append(f"event {n} in {sql}: {bad}")
            elif n <= goes_on and not seen.get("names"):
                sectors, found = on_it, seen
    return tried, wrong, flushes, events[first][1] and events[first][1].sql, is_told


def file_system(program, number, kind):
    """Plays all histories on this file system, and the last one without each of its flushes. Gives what is wrong."""
    with tempfile.TemporaryDirectory() as home:
        ENVIRONMENT.update({name: f"{home}/{name}" for name in ("LD_PRELOAD", "FLUSHES", "ANSWERS", "KILL")})
        run(["cc", "-shared", "-fPIC", "-o", ENVIRONMENT["LD_PRELOAD"], Path(__file__).parent / "leave_out.c"])
        disk, failed = Disk(number, kind, Path(tempfile.mkdtemp(dir=home))), []
        for history in HISTORIES:
            tried, wrong, flushes, *_ = play(disk, program, history)
            print(f"{kind}, {history}: {len(wrong)} of {tried} disks are wrong", flush=True)
            failed += [f"{kind}, {history}, {it}" for it in wrong[:5]]
        for n, (call, path, _) in enumerate(flushes, 1):
            if path == home:
                continue  # The first start also flushes the folder around the disk, which isn't on it.
            tried, wrong, _, sql, is_told = play(disk, program, history, n)
            flush = f"{kind}, without {call} of {path.removeprefix(str(disk.folder)) or '/'} in {sql}"
            print(f"{flush}: {len(wrong)} of {tried} disks are wrong", flush=True)
            if call == "fdatasync" and not wrong and is_told:
                failed.append(f"{flush}: a client was told of this commit next, and no disk shows that it can be lost")
    return failed


if __name__ == "__main__":
    program, *kinds = sys.argv[1:] or sys.exit(__doc__)
    run(["modprobe", "nbd"])
    with ProcessPoolExecutor() as pool:
        wrong = pool.map(partial(file_system, Path(program).resolve()), count(), kinds or KINDS)
        sys.exit("\n".join(chain(*wrong)) or 0)
