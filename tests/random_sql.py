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
import dataclasses
import random
import re
import shutil
import sys
import time

from answers import Difference, same, text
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
        """The first difference, or None."""
        theirs.clear()
        ours.clear()
        for number, step in enumerate(self.steps):
            one, other = theirs.ask(step), ours.ask(step)
            if counts is not None:
                counts[(step.sql.split() or ["crash"])[0], one[-1].outcome] += 1
            if not same(step, one, other):
                said = f"{theirs.server.name} says\n{text(one)}\n{ours.server.name} says\n{text(other)}"
                return Difference(number, one[-1].outcome, other[-1].outcome, said)
        return None

    def shown(self):
        lines = []
        for step in self.steps:
            line = "-- kill LemmaDB and start it again" if step.crash else f"{step.sql};"
            if step.params is not None:
                line += f"  -- with {step.params}" + (", the answer in binary" if step.binary else "")
            lines.append("    " + line)
        return "\n".join(lines)


# ---- Making it small

WORDS = re.compile(r"(?:'(?:[^']|'')*'|\w+|::|<>|<=|>=|\|\||[^\s\w])\s*")
# A part of a statement begins and ends beside one of these.
EDGES = {",", "(", ")", "AND", "OR", "NOT", "CASE", "WHEN", "THEN", "ELSE", "END", "FROM", "WHERE", "GROUP", "HAVING",
         "ON", "USING", "RETURNING", "DEFAULT", "CHECK", "UNIQUE", "::", "JOIN", "LEFT", "RIGHT", "FULL", "NATURAL",
         "LATERAL"}


def shrink(script, is_enough, seconds=60):
    """Takes away steps, then parameters, and then words, as long as what is left is enough."""
    until = time.monotonic() + seconds
    size = len(script.steps) // 2
    while size:
        at = 0
        while at < len(script.steps) and time.monotonic() < until:
            whole = script.steps
            script.steps = whole[:at] + whole[at + size:]
            if not is_enough():
                script.steps = whole
                at += size
        size //= 2
    for step in script.steps if isinstance(script, Script) else ():
        if step.params is not None:
            before = dataclasses.replace(step)
            # PREPARE has parameters of its own.
            value = lambda n: quoted(step.plain[int(n[1]) - 1]) if step.plain else n[0]
            step.sql, step.params = re.sub(r"\$(\d+)", value, step.sql), None
            if not is_enough():
                step.sql, step.params = before.sql, before.params
                continue
        texts = shorter(step.sql)
        while time.monotonic() < until and (text := next(texts, None)):
            step.sql, before = text, step.sql
            if is_enough():
                texts = shorter(text)
            else:
                step.sql = before


def shorter(sql):
    """The statement without one of its parts, for each part. The longest go first."""
    # Without its ORDER BY, a LIMIT has several right answers.
    head, order, tail = sql.partition(" ORDER BY ")
    words = WORDS.findall(head)
    edges = [n for n in range(len(words) + 1) if {word.strip() for word in words[max(n - 1, 0):n + 1]} & EDGES]
    parts = [(start, end) for start in edges for end in edges if start < end and is_balanced(words[start:end])]
    for start, end in sorted(parts, key=lambda part: part[0] - part[1]):
        yield "".join(words[:start] + words[end:]) + order + tail


def is_balanced(words):
    depth = 0
    for word in words:
        depth += (word[0] == "(") - (word[0] == ")")
        if depth < 0:
            return False
    return depth == 0


def quoted(value):
    return "NULL" if value is None else "'" + value.replace("'", "''") + "'"


# ---- All of it

def report(script, seed, found, run):
    """Prints the smallest script that has the same kind of difference, and ends."""
    def is_enough():
        again = run()
        return again and (again.theirs, again.ours) == (found.theirs, found.ours)

    print(f"Seed {seed} gives different answers.", file=sys.stderr)
    whole, script.steps = script.steps, script.steps[: found.step + 1]
    if is_enough():
        shrink(script, is_enough)
        found = run() or found
    else:
        script.steps = whole
        print("It doesn't do so each time.", file=sys.stderr)
    sys.exit(f"The smallest script that still does:\n\n{script.shown()}\n\n{found.text}")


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
                report(script, seed, found, lambda: script.run(theirs, ours))
    for (what, outcome), count in sorted(counts.items()):
        print(f"{count:7} {what} {outcome}")
    answers = sum(count for (what, outcome), count in counts.items() if what != "crash" and outcome != "waits")
    print(f"{answers} answers are the same, seeds {args.seed} to {seed}")


if __name__ == "__main__":
    main()
