#!/usr/bin/env python3
"""Ask LemmaDB and PostgreSQL 18 the same random questions, and compare every answer.

usage: random_sql.py [--seconds N] [--seed N] [--rounds N] [--program PATH] [--bin FOLDER]

A round is one seed: a script of one session, with a crash of LemmaDB now and then, or a schedule of two
or three sessions that get in each other's way. If an answer differs, everything that isn't needed for that
is taken away, and what is left is printed. `--seed N --rounds 1` runs that round again.

`--self` compares PostgreSQL with another PostgreSQL that has to plan its queries otherwise. What differs
then was a question with several right answers, and so a mistake in the generator.
"""
import argparse
import collections
import random
import shutil
import sys
import time

from answers import same, text
from client import Answer, Lost
from random_schedules import Schedule
from random_statements import Writer
from servers import LemmaDB, Postgres, lemmadb_program

SOON = {"deadlock_timeout": "10ms"}
IN_ORDER = {"enable_indexscan": "off", "enable_indexonlyscan": "off", "enable_bitmapscan": "off"}
OTHERWISE = {"enable_seqscan": "off", "enable_hashagg": "off", "enable_hashjoin": "off", "enable_sort": "off"}


class Side:
    """One of the two databases, with a session for the script that is running."""

    def __init__(self, server):
        self.server = server
        self.client = server.connect()
        self.sessions = []  # More of them, for the schedules

    def clear(self):
        """Makes the database empty again."""
        self.client.close()
        if isinstance(self.server, LemmaDB):
            self.server.kill()
            shutil.rmtree(self.server.data)
            self.server.start()
        self.client = self.server.connect()
        if isinstance(self.server, Postgres):
            self.client.rows("DROP SCHEMA public CASCADE; CREATE SCHEMA public")

    def crash(self):
        """An open transaction ends either way. Only LemmaDB has to find its rows again."""
        self.client.close()
        if isinstance(self.server, LemmaDB):
            self.server.kill()
            self.server.start()
        self.client = self.server.connect()

    def ask(self, step):
        if step.crash:
            self.crash()
            return [Answer("crash")]
        try:
            return self.client.ask(step.sql, step.params, step.binary)
        except Lost as error:
            return [Answer(error={"C": "lost", "M": f"{error}. {self.server.last_words()}"})]


# ---- One session

class Script:
    """A list of steps for one session."""

    def __init__(self, seed):
        rng = random.Random(seed)
        self.steps = Writer(rng).script(rng.choice([15, 40, 80]))

    def run(self, theirs, ours, counts=None):
        """The first difference as text, and the step that has it, or None."""
        theirs.clear()
        ours.clear()
        for number, step in enumerate(self.steps):
            one, other = theirs.ask(step), ours.ask(step)
            if counts is not None:
                counts[(step.sql.split() or ["crash"])[0], one[-1].error["C"] if one[-1].error else "fine"] += 1
            if not same(step, one, other):
                return number, f"{theirs.server.name} says\n{text(one)}\n{ours.server.name} says\n{text(other)}"
        return None

    def shown(self):
        lines = []
        for step in self.steps:
            line = "-- kill LemmaDB and start it again" if step.crash else f"{step.sql};"
            if step.params is not None:
                line += f"  -- with {step.params}" + (", the answer in binary" if step.binary else "")
            lines.append("    " + line)
        return "\n".join(lines)


def smallest(script, differs):
    """Takes away steps as long as some answer still differs."""
    size = max(len(script.steps) // 2, 1)
    while size:
        at = 0
        while at < len(script.steps):
            whole = script.steps
            script.steps = whole[:at] + whole[at + size:]
            if not differs(script):
                script.steps = whole
                at += size
        size //= 2


# ---- All of it

def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--seconds", type=float, default=60)
    parser.add_argument("--seed", type=int, default=1, help="the first round's seed")
    parser.add_argument("--rounds", type=int, default=10**9)
    parser.add_argument("--program", help="the lemmadb program, which is built if this is left out")
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    parser.add_argument("--self", action="store_true", dest="itself")
    args = parser.parse_args()
    other = Postgres(args.bin, **SOON, **OTHERWISE) if args.itself else LemmaDB(lemmadb_program(args.program))
    counts = collections.Counter()
    with Postgres(args.bin, **SOON, **IN_ORDER) as reference, other as tested:
        theirs, ours, until = Side(reference), Side(tested), time.monotonic() + args.seconds
        for seed in range(args.seed, args.seed + args.rounds):
            if time.monotonic() > until:
                break
            script = Schedule(seed) if seed % 2 else Script(seed)
            found = script.run(theirs, ours, counts)
            if found:
                script.steps = script.steps[: found[0] + 1]
                smallest(script, lambda script: script.run(theirs, ours))
                again = script.run(theirs, ours) or found
                sys.exit(f"Seed {seed} gives different answers. The smallest script that still does:\n\n"
                         f"{script.shown()}\n\n{again[1]}")
    for (what, outcome), count in sorted(counts.items()):
        print(f"{count:7} {what} {outcome}")
    print(f"{sum(counts.values())} answers are the same, seeds {args.seed} to {seed}")


if __name__ == "__main__":
    main()
