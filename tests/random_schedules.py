"""Two or three sessions at once, step by step: who has to wait, what each one sees, and who is turned away.

PostgreSQL goes first and says for each step whether the session waits. So LemmaDB is only asked whether it does
the same, and no guess about time decides: a slow machine can hide a difference, and can't invent one. At the end it
is killed, and has to have the same rows after its next start.

Three things are not compared. PostgreSQL stores a row and then looks whether another one has its key, and LemmaDB looks
first. So while a statement waits for a key, PostgreSQL makes others wait for its row too, and LemmaDB doesn't. And in
LemmaDB nobody who only reads waits for a DROP or ALTER TABLE, or it for them. So nobody reads where tables change.
And whoever takes a number of a serial column keeps it from being dropped or restarted in PostgreSQL until the whole
transaction ends, also if a ROLLBACK TO has taken back all that it did to the table.
"""
import random
import time
from dataclasses import dataclass, field

from answers import Difference, same, text
from client import Lost
from random_statements import saving

START = [
    "CREATE TABLE t (id int PRIMARY KEY, v int NOT NULL, u int UNIQUE)",
    "INSERT INTO t VALUES (1, 10, 1), (2, 20, 2), (3, 30, 3), (4, 40, NULL)",
]
# What a table that comes and goes begins with. Its rows have numbers, which nobody may get twice.
COUNTED = "CREATE TABLE t (id int PRIMARY KEY, v int NOT NULL, u int UNIQUE, n serial)"
CHANGES = ["ALTER TABLE t ADD COLUMN w int DEFAULT 7", "ALTER TABLE t DROP COLUMN w", "ALTER TABLE t ALTER v TYPE bigint",
           "ALTER TABLE t ADD CONSTRAINT much CHECK (v < 45)", "ALTER TABLE t DROP CONSTRAINT IF EXISTS much",
           "ALTER TABLE t RENAME TO s", "ALTER TABLE s RENAME TO t", "TRUNCATE t", "TRUNCATE t RESTART IDENTITY"]
# Whoever takes a number keeps others from changing the sequence until the transaction ends.
NUMBERS = ["SELECT nextval('q')", "SELECT nextval('q'), nextval('q')", "SELECT setval('q', 50)",
           "INSERT INTO t VALUES (100 + nextval('q'), 1, NULL) RETURNING id", "ALTER SEQUENCE q INCREMENT BY 3",
           "ALTER SEQUENCE q RESTART", "ALTER SEQUENCE q OWNED BY t.id", "ALTER SEQUENCE q OWNED BY NONE"]
# Rows are then changed in the order of their ids, as in LemmaDB. Else one of the two could lock them in another.
BY_ID = "SET enable_seqscan = off; SET enable_indexscan = on"


@dataclass
class Turn:
    session: int
    sql: str
    keys: tuple = ()
    loose: bool = False


@dataclass
class Event:
    """What a turn did in PostgreSQL."""
    skipped: bool = False  # The session still waited
    answers: dict = field(default_factory=dict)  # By session, since the turn can end the waiting of others
    waiting: set = field(default_factory=set)


class Undetermined(Exception):
    """From here on both can be right and differ. Two sessions may wait for the same thing, and SQL doesn't say who
    gets it."""


def reading(rng, k):
    x = rng.choice([15, 25, 35])
    return rng.choice(["SELECT * FROM t ORDER BY id", "SELECT count(*), sum(v) FROM t",
                       f"SELECT v FROM t WHERE id = {k}", f"SELECT id FROM t WHERE v > {x} ORDER BY id"])


def writing(rng, k):
    """Each of these changes v. PostgreSQL takes a row that is written anew for another one, even if it is the same."""
    n, u, x = rng.randint(1, 9), rng.randint(1, 6), rng.choice([15, 25, 35])
    return rng.choice([
        f"UPDATE t SET v = v + {n} WHERE id = {k} RETURNING v", f"UPDATE t SET v = v + {n} WHERE id = {k}",
        f"UPDATE t SET v = v + {n} WHERE id >= {k}", f"UPDATE t SET v = v + {n} WHERE id > 0 AND v > {x}",
        f"UPDATE t SET v = {n} WHERE id = {k} AND v > {x}", f"UPDATE t SET u = {u}, v = v + 1 WHERE id = {k}",
        f"DELETE FROM t WHERE id = {k}", f"DELETE FROM t WHERE id > 0 AND v > {x} RETURNING id",
        # After a wait, a subquery about the same id gives what it gave when the statement began.
        f"UPDATE t SET v = v + 1 + (SELECT count(*) FROM t AS o WHERE o.id <> t.id AND o.v > {x}) WHERE id = {k}",
        f"DELETE FROM t WHERE id = {k} AND EXISTS (SELECT FROM t AS o WHERE o.id <> t.id AND o.v > {x})",
        f"WITH w AS (SELECT count(*) AS n FROM t WHERE v > {x}) UPDATE t SET v = v + (SELECT n FROM w) + 1 WHERE id = {k}",
        # A row that comes back after its id was deleted has a place at the end of the order, so new ids do too.
        f"INSERT INTO t VALUES ({k}, {n}, NULL)", f"INSERT INTO t VALUES ({rng.randint(5, 7)}, {n}, {u})",
        f"INSERT INTO t VALUES ({k}, {n}, NULL) ON CONFLICT (id) DO UPDATE SET v = t.v + excluded.v RETURNING v",
        f"INSERT INTO t VALUES ({k}, {n}, NULL) ON CONFLICT (id) DO UPDATE SET v = excluded.v WHERE t.v > {x}",
        f"INSERT INTO t VALUES ({rng.choice([k, 5])}, {n}, {u}) ON CONFLICT DO NOTHING",
    ])


def taking(rng, k):
    return rng.choice([f"UPDATE t SET v = v + 1 WHERE id = {k} RETURNING v", f"UPDATE t SET v = v + 1 WHERE id = {k}",
                       f"DELETE FROM t WHERE id = {k}", f"INSERT INTO t VALUES ({k + 4}, 1, NULL)"])


def defining(rng, is_open):
    """Takes the table away, makes it anew, changes it, or gives it an index. Of two that make one in a transaction block,
    the second waits in LemmaDB, and fails in PostgreSQL."""
    index = [] if is_open else ["CREATE INDEX ON t (u)"]
    return rng.choice(["DROP TABLE t", "DROP TABLE IF EXISTS t", COUNTED, COUNTED, *index, *CHANGES])


def takes_early(sql):
    """Whether this can wait for one key when PostgreSQL has already taken a row or another key for it."""
    return "SET u" in sql or (sql.startswith("INSERT") and "CONFLICT" not in sql and "NULL" not in sql)


class Schedule:
    def __init__(self, seed):
        rng = random.Random(seed)
        self.count = rng.choice([2, 2, 3])
        hot = rng.randint(1, 3)  # The row that most statements are about, so that they meet
        crossing = rng.random() < 0.3  # Each takes one row after the other, so that a deadlock is likely
        moving = rng.random() < 0.3  # The table comes and goes. Only READ COMMITTED always finds a new one
        counting = not moving and rng.random() < 0.3
        self.start = [COUNTED if moving else START[0], START[1], "CREATE SEQUENCE q"]
        self.steps, is_open = [], [False] * self.count
        names = [[] for _ in range(self.count)]
        for _ in range(rng.randint(8, 32)):
            session = rng.randrange(self.count)
            if is_open[session] and rng.random() < 0.25:
                self.steps.append(Turn(session, saving(rng, names[session])))
            elif rng.random() < (0.15 if is_open[session] else 0.85):
                level = "" if moving or counting else rng.choice(["", " ISOLATION LEVEL REPEATABLE READ"])
                word = rng.choice(["COMMIT", "COMMIT", "ROLLBACK"]) if is_open[session] else f"BEGIN{level}"
                self.steps.append(Turn(session, word))
                is_open[session], names[session] = not is_open[session], []
            elif moving and rng.random() < 0.3:
                self.steps.append(Turn(session, defining(rng, is_open[session])))
            elif counting and rng.random() < 0.7:
                self.steps.append(Turn(session, rng.choice(NUMBERS)))
            elif crossing:
                self.steps.append(Turn(session, taking(rng, rng.randint(1, 3))))
            else:
                k = hot if rng.random() < 0.7 else rng.randint(1, 3)
                reads = not moving and rng.random() < 0.25
                self.steps.append(Turn(session, reading(rng, k) if reads else writing(rng, k)))
        self.bound = [rng.random() < 0.5 for _ in range(self.count)]  # Who sends its statements as drivers do

    def send(self, sessions, turn):
        client = sessions[turn.session]
        (client.send_bound if self.bound[turn.session] else client.send)(turn.sql)

    def shown(self):
        lines = self.start + [f"{'ABC'[turn.session]}: {turn.sql}" for turn in self.steps]
        lines[3:3] = [f"-- {name} uses the extended protocol" for name, bound in zip("ABC", self.bound) if bound]
        return "\n".join(f"    {line}" + (";" if line[:2] != "--" else "") for line in lines)

    def run(self, theirs, ours, counts=None):
        """The first difference, or None."""
        ending = [Turn(session, "COMMIT") for session in range(self.count)] * self.count
        turns = self.steps + ending + [Turn(0, "SELECT * FROM t ORDER BY id")]
        return self.ask_lemmadb(ours, turns, self.ask_postgres(theirs, turns), counts)

    # ---- PostgreSQL

    def ask_postgres(self, side, turns):
        side.client.rows("DROP TABLE IF EXISTS t, s; DROP SEQUENCE IF EXISTS q")
        for sql in self.start:
            side.client.rows(sql)
        while len(side.sessions) < self.count:
            side.sessions.append(side.server.connect())
            side.sessions[-1].rows(BY_ID)
        sessions, events, waiting = side.sessions[: self.count], [], {}  # What each one that waits has asked
        try:
            for turn in turns:
                if turn.session in waiting:
                    events.append(Event(skipped=True, waiting=set(waiting)))
                    continue
                self.send(sessions, turn)
                early = {session for session, sql in waiting.items() if takes_early(sql)}
                waiting[turn.session] = turn.sql
                answers = self.settle(side.client, sessions, set(waiting), early)
                waiting = {session: sql for session, sql in waiting.items() if session not in answers}
                events.append(Event(answers=answers, waiting=set(waiting)))
        except Undetermined:  # What came before still counts.
            numbers = ", ".join(str(session.process) for session in sessions)
            side.client.rows(f"SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity WHERE pid IN ({numbers})")
            side.sessions = []
        return events

    def settle(self, monitor, sessions, busy, early):
        """The answers that came by the time when every other busy session waits for someone."""
        answers = {}
        while True:
            for session in sorted(busy):
                if sessions[session].answered():
                    answers[session] = sessions[session].found
                    busy = busy - {session}
            blockers = self.blockers(monitor, sessions, busy)
            held = [holder for holders in blockers.values() for holder in holders]
            if early & set(held) or (early and any(found[-1].outcome == "40P01" for found in answers.values())):
                raise Undetermined
            if all(blockers.values()) and not circular(blockers):
                break
            time.sleep(0.001)
        if len(held) > len(set(held)):
            raise Undetermined
        if busy:
            time.sleep(0.02)  # Who waits for longer than deadlock_timeout won't look for a deadlock again.
        return answers

    def blockers(self, monitor, sessions, busy):
        if not busy:
            return {}
        numbers = ", ".join(str(sessions[session].process) for session in busy)
        rows = monitor.rows("SELECT pid, array_to_string(pg_blocking_pids(pid), ' '), EXISTS (SELECT FROM pg_locks l"
                            " WHERE l.pid = a.pid AND NOT granted AND (locktype = 'tuple' OR relation IN"
                            " (SELECT oid FROM pg_class WHERE relkind = 'S')))"
                            f" FROM pg_stat_activity a WHERE pid IN ({numbers})")
        if any(row[2] == "t" for row in rows):
            raise Undetermined
        by_number = {str(session.process): place for place, session in enumerate(sessions)}
        return {by_number[row[0]]: [by_number[number] for number in row[1].split()] for row in rows}

    # ---- LemmaDB

    def ask_lemmadb(self, side, turns, events, counts=None):
        side.clear()
        for sql in self.start:
            side.client.rows(sql)
        sessions = [side.server.connect() for _ in range(self.count)]
        asked = [[] for _ in sessions]  # What each one has sent, from its last BEGIN on
        try:
            for number, (turn, event) in enumerate(zip(turns, events)):
                if event.skipped:
                    continue
                self.send(sessions, turn)
                asked[turn.session] = ([] if "BEGIN" in turn.sql else asked[turn.session]) + [turn.sql]
                found = self.check(sessions, asked, number, turn, events)
                if found:
                    return found
                if counts is not None:  # Only what both did counts, and a wait once, however long it is.
                    for answers in event.answers.values():
                        counts["schedules", answers[-1].outcome] += 1
                    counts["schedules", "waits"] += turn.session in event.waiting
            if len(events) == len(turns):
                side.crash()
                theirs, again = events[-1].answers[0], side.client.ask(turns[-1].sql)
                if not same(turns[-1], theirs, again):
                    said = f"after a crash PostgreSQL says\n{text(theirs)}\nLemmaDB says\n{text(again)}"
                    return Difference(len(turns) - 1, theirs[-1].outcome, again[-1].outcome, said)
        except Undetermined:
            pass
        finally:
            for session in sessions:
                session.close()
        return None

    def check(self, sessions, asked, number, turn, events):
        """What LemmaDB does otherwise after this turn, or None."""
        event, where = events[number], f"at {'ABC'[turn.session]}: {turn.sql}\n"
        # A session that still waited has left out its COMMIT. So an index can come in a transaction block after all.
        if turn.sql.startswith("CREATE INDEX") and len(asked[turn.session]) > 1:
            raise Undetermined
        # On a busy machine PostgreSQL can look for a deadlock too late, and turns away one that has waited for longer.
        if any(found[-1].outcome == "40P01" for session, found in event.answers.items() if session != turn.session):
            raise Undetermined
        for session, theirs in event.answers.items():
            name, wanted, sent = "ABC"[session], theirs[-1].outcome, asked[session]
            try:
                ours = sessions[session].answers(10)
            except Lost as error:
                said = f"PostgreSQL says to {name}\n{text(theirs)}\nLemmaDB lets it wait: {error}"
                return Difference(number, wanted, "waits", where + said)
            if not same(turn, theirs, ours):
                # If a session has put a row where it still sees an old one, only PostgreSQL knows which is its own.
                if "REPEATABLE" in sent[0] and "DO UPDATE" in sent[-1] and ours[-1].outcome == "40001":
                    raise Undetermined
                # When two make the same table, PostgreSQL's catalog has a duplicate key.
                if sent[-1] == COUNTED and (wanted, ours[-1].outcome) == ("23505", "42P07"):
                    raise Undetermined
                said = f"PostgreSQL says to {name}\n{text(theirs)}\nLemmaDB says to {name}\n{text(ours)}"
                return Difference(number, wanted, ours[-1].outcome, where + said)
        for session in sorted(event.waiting):
            if sessions[session].answered(0.02 if session == turn.session else 0):
                ours = sessions[session].found
                said = f"PostgreSQL lets {'ABC'[session]} wait\nLemmaDB says to it\n{text(ours)}"
                return Difference(number, "waits", ours[-1].outcome, where + said)
        return None


def circular(blockers):
    """Whether some session waits for itself in the end."""
    for start in blockers:
        reached, new = set(), {start}
        while new:
            new = {holder for session in new for holder in blockers.get(session, [])} - reached
            reached |= new
        if start in reached:
            return True
    return False
