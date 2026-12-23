#!/usr/bin/env python3
"""Check that the contracts of lemma_core say what its code does, on random histories.

usage: agree.py [--parts] [--steps N] [--rounds N] [--seed N] [--jobs N] [--keep DIR]

The code is run as plain Rust. Each call, its answer and the whole state before and
after it become a statement in AnTT, `insert 3 0 [..] BEFORE ≡ (AFTER, Row 1)`, and
AnTT computes the left side from specs/. So a contract that is wrong, or code that
breaks it, is found here before the Rattle compiler has seen either.

A row's keys go into trees once it has many versions and more than a few of them go. Here two are many and one is a few,
so that a short history does that too.

With --parts the calls go to the seven smaller crates instead: comparison, row and key bytes,
WHERE, ORDER BY, LIMIT, joins, aggregates, damaged logs, locks, snapshots and the index.

These are examples. They prove nothing about other calls.
ANTT, RATTLE and RUSTC name the checker, Rattle's checkout and the Rust compiler.
"""
import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ENGINE = Path(__file__).resolve().parent.parent
CRATES = ["lemma_row", "lemma_key", "lemma_mvcc", "lemma_lock", "lemma_index", "lemma_wal", "lemma_exec"]
RUSTC = os.environ.get("RUSTC", "rustc")

TOKEN = re.compile(r'\s*(-?\d+|[A-Za-z_]\w*|\.\.|[\[\](){},:])')


class Reader:
    """Reads what Rust's `{:?}` prints into tuples, lists and (name, fields) pairs."""

    def __init__(self, text):
        self.words = TOKEN.findall(text)
        self.at = 0

    def peek(self):
        return self.words[self.at] if self.at < len(self.words) else None

    def take(self, want=None):
        word = self.words[self.at]
        assert want is None or word == want, (want, self.words[max(0, self.at - 5):self.at + 5])
        self.at += 1
        return word

    def until(self, end):
        items = []
        while self.peek() != end:
            items.append(self.value())
            if self.peek() == ",":
                self.take()
        self.take(end)
        return items

    def value(self):
        word = self.take()
        if re.fullmatch(r"-?\d+", word):
            return int(word)
        if word == "[":
            return self.until("]")
        if word == "(":
            return tuple(self.until(")"))
        if word in ("true", "false"):
            return word == "true"
        if self.peek() == "(":
            self.take()
            return (word, self.until(")"))
        if self.peek() == "{":
            self.take()
            fields = {}
            while self.peek() != "}":
                name = self.take()
                self.take(":")
                fields[name] = self.value()
                if self.peek() == ",":
                    self.take()
            self.take("}")
            return (word, fields)
        return (word, [])


def tree(index):
    """What an index means: the pairs of all its pages, in order."""
    return [(entry[1]["key"], entry[1]["id"]) for page in index[1]["pages"] for entry in page]


def number(n):
    return str(n)


def term(it):
    if it is True or it is False:
        return "true" if it else "false"
    if isinstance(it, int):
        return number(it)
    if isinstance(it, list):
        return "[ " + ", ".join(map(term, it)) + " ]" if it else "[]"
    name, inside = it if len(it) == 2 and isinstance(it[0], str) else (None, it)
    if name is None:
        return "(" + ", ".join(map(term, inside)) + ")"
    if name == "Index":
        return term(tree(it))
    if name in ("Int", "Signed"):
        n = f"pos {inside[0]}" if inside[0] >= 0 else f"negsuc {-inside[0] - 1}"
        return f"Int ({n})" if name == "Int" else n
    if name in ("Some", "None"):
        return f"some {argument(inside[0])}" if inside else "none"
    if isinstance(inside, dict):
        return "record { " + "; ".join(f"{k} = {term(v)}" for k, v in inside.items()) + " }"
    return " ".join([name] + [argument(x) for x in inside])


def argument(it):
    text = term(it)
    return f"({text})" if " " in text and text[0] not in "[(" else text


def few(text):
    """The source of lemma_core in which two versions of a row are many, and one that goes is a few."""
    for name, number in (("MANY", 2), ("FEW", 1)):
        text, found = re.subn(rf"\bconst {name}: usize = \d+;", f"const {name}: usize = {number};", text)
        if found != 1:
            raise SystemExit(f"lemma_core no longer has {name}")
    return text


def rust(work, parts):
    """A copy of the crates in which every type can be printed, and a program that prints."""
    for crate in CRATES + ["lemma_core"]:
        shutil.copytree(ENGINE / crate / "src", work / "debug" / crate / "src")
        for source in (work / "debug" / crate / "src").rglob("*.rt"):
            text = source.read_text()
            text = re.sub(r"#\[derive\(((?:(?!Debug)[^)])*)\)\]", r"#[derive(\1, Debug)]", text)
            source.write_text(few(text) if source.match("lemma_core/src/lib.rt") else text)
    strip = [sys.executable, "-I", str(ENGINE / "tools/strip.py"), str(work / "rust")]
    subprocess.run(strip + [str(work / "debug" / crate) for crate in CRATES + ["lemma_core"]], check=True)
    core = work / "rust/lemma_core/lib.rs"
    core.write_text(core.read_text() + "\npub mod agree;\n")
    shutil.copy(ENGINE / "lemma_core/tests/agree.rs", work / "rust/lemma_core/agree.rs")
    flags = [RUSTC, "--edition", "2024", "-A", "warnings", "-C", "overflow-checks=on", "-L", str(work)]
    externs = []
    for crate in CRATES + ["lemma_core"]:
        library = work / f"lib{crate}.rlib"
        subprocess.run(flags + externs + ["--crate-type", "rlib", "--crate-name", crate, "-o", str(library),
                                          str(work / "rust" / crate / "lib.rs")], check=True)
        externs += ["--extern", f"{crate}={library}"]
    main = ENGINE / "tools/agree_parts.rs"
    if not parts:
        main = work / "main.rs"
        main.write_text("fn main() { let a: Vec<u64> = std::env::args().skip(1).map(|x| x.parse().unwrap()).collect();"
                        " lemma_core::agree::run(a[0], a[1] as usize); }\n")
    subprocess.run(flags + externs + ["-o", str(work / "agree"), str(main)], check=True)
    return work / "agree"


HEAD = """-- Written by engine/tools/agree.py from calls that the code made. AnTT computes every left side.
from Prim.Native.Nat use ℕ
from Rattle.lemma_exec.types use And, Compare, IsNull, Not, Or, Pred
from Rattle.lemma_row.types use Flag, Int, Null, Text, Value
from Rattle.lemma_core.specs.Drafts use finish_index, grow_index, start_index
from Rattle.lemma_core.specs.Plan use early, index_used, matching_rows, part, query, reads, stops_early
from Rattle.lemma_core.specs.Engine use
    Rows, abort, begin, commit, create_index, create_table, cut_log, delete, drop_empty, drop_last_index, entries_in,
    get, hold, index_scan, insert, lock, mark, oldest, recover, rows_stored, scan, stored, table_at, undo_to, update,
    vacuum, vacuum_rows
from Rattle.lemma_core.specs.Table use has_unique, moves_key
from Rattle.lemma_core.types use
    AddIndex, AddTable, BadInput, Blocked, Complete, Conflict, Db, Deadlock, Done, Duplicate, Ended, Every, Full, Gone,
    KeyShare, Live, Missing, More, NoKeyUpdate, NoTransaction, Put, Refused, RolledBack, Row, Share, Twice, Update
from RattleGenerated.Prelude use Err, Ok
from RattleIntegers.Integer use negsuc, pos
from native.List use length
from std.Bool use Bool, false, true
from std.List use List, [], ◌∷◌
from std.Option use Option, none, some
from std.Path use refl, ◌≡◌

abbrev frame_count : Db → ℕ
frame_count db = db.frames

abbrev table_count : Db → ℕ
table_count db = length db.tables

abbrev table_has_unique : ℕ → Db → Bool
table_has_unique table db = has_unique (table_at table db).indexes

abbrev table_moves_key : ℕ → (old new : List Value) → Db → Bool
table_moves_key table old new db = moves_key old new (table_at table db).indexes

-- Rows that are lent have to be the ones that would be copied.
abbrev matching_lent : ℕ → ℕ → Pred → Db → Option Rows
matching_lent = matching_rows

abbrev part_lent : ℕ → ℕ → Pred → ℕ → ℕ → Db → Option (Rows × Option ℕ)
part_lent = part

"""


def statements(lines):
    out, state, count, tried = [HEAD], None, 0, {}
    names = 0

    def keep(text):
        nonlocal names
        names += 1
        out.append(f"abbrev s{names} : Db\ns{names} = {term(Reader(text).value())}\n\n")
        return f"s{names}"

    for line in lines:
        call, answer, after = line.split("\t")
        name = call.split(" ")[0]
        if name == "start":
            state = keep(after)
            continue
        reader = Reader(call[len(name):])
        inputs = []
        while reader.peek() is not None:
            inputs.append(reader.value())
        result = term(Reader(answer).value()) if answer else None
        left = " ".join([name] + [argument(x) for x in inputs] + ([] if name == "recover" else [state]))
        if name in ("begin", "cut_log"):
            right = state = keep(after)
        elif after:
            state = keep(after)
            right = f"({state}, {result})"
        else:
            right = result
        count += 1
        # A part of an index gives the draft first, and then how far it came.
        kind = re.search(r"\w+(?=\)$)" if name == "grow_index" else r"\w+", answer)
        kind = "" if kind is None or kind[0].isdigit() or name == "recover" else kind[0]
        tried[(name, kind)] = tried.get((name, kind), 0) + 1
        out.append(f"c{count} : {left} ≡ {right}\nunfolding Rattle.lemma_index.specs.cmp Rattle.lemma_wal.specs.frame_crc\nc{count} = refl\n\n")
    return "".join(out), count, tried


PARTS_HEAD = """-- Written by engine/tools/agree.py from calls that the code made. AnTT computes every left side.
from Rattle.lemma_exec.specs use
    ahead, count_of, fits_i64, joined, largest, smallest, sort, sum_of, total_of, truth, where_true
from Rattle.lemma_exec.types use And, Compare, IsNull, Not, Or
from Rattle.lemma_index.specs use Pair, cut, ends, has, put, range, within
from Rattle.lemma_key.specs use encode_key
from Rattle.lemma_lock.specs use blocker, conflicts, deadlock, released, tried
from Rattle.lemma_lock.types use Held
from Rattle.lemma_mvcc.specs use horizon, removable, visible
from Rattle.lemma_row.specs use compare, compare_rows, decode_row, encode_row
from Rattle.lemma_row.types use Flag, Int, Null, Text, Value
from Rattle.lemma_wal.specs use recover as wal_recover
from RattleIntegers.Integer use negsuc, pos, ℤ
from Prim.Native.Nat use ℕ
from native.List use take
from std.Bool use Bool, false, not, true
from std.List use List, [], ◌++◌, ◌∷◌
from std.Option use Option, none, some
from std.Path use refl, ◌≡◌

-- Their contracts have a clause for each part of the answer.
abbrev count_sum : ℕ → List (List Value) → ℕ × Option ℤ × Bool
count_sum column rows = (count_of column rows, sum_of column rows, not (fits_i64 (total_of column rows)))

abbrev min_max : ℕ → List (List Value) → Value × Value
min_max column rows = (smallest column rows, largest column rows)

-- The same for rows that are lent
abbrev count_sum_lent : ℕ → List (List Value) → ℕ × Option ℤ × Bool
count_sum_lent = count_sum

abbrev min_max_lent : ℕ → List (List Value) → Value × Value
min_max_lent = min_max

abbrev top_lent : ℕ → Bool → List (List Value) → ℕ → List (List Value)
top_lent column desc rows k = take k (sort (ahead column desc) rows)

abbrev push_row : List ℕ → List Value → Bool × List ℕ
push_row out row = elim (encode_row row) [ | none ↦ (false, out) | some bytes ↦ (true, out ++ bytes) ]

abbrev try_lock : Held → List Held → Option ℕ × List Held
try_lock it table = (blocker it.owner it.object it.mode table, tried it.owner it.object it.mode table)

abbrev index_insert : Pair → List Pair → Bool × List Pair
index_insert it pairs = (not (has it pairs), put it pairs)

abbrev index_remove : Pair → List Pair → Bool × List Pair
index_remove it pairs = (has it pairs, cut it pairs)

abbrev index_first : List ℕ → List ℕ → ℕ → List Pair → List Pair
index_first low high limit pairs = take limit (within low (some high) pairs)

abbrev index_last : List ℕ → List ℕ → ℕ → List Pair → List Pair
index_last low high limit pairs = ends limit (within low (some high) pairs)

abbrev index_range : List ℕ → Option (List ℕ) → ℕ → List Pair → List ℕ
index_range = range

"""


def parts_statements(lines):
    out, tried = [PARTS_HEAD], {}
    for i, line in enumerate(lines, 1):
        left, *inputs, answer = line.split("\t")
        name = re.search(r"\w+", left[left.find("sort"):] if left.startswith("take") else left)[0]
        name = "top_k" if left.startswith("take") else name
        for j, text in enumerate(inputs, 1):
            left = left.replace(f"${j}", argument(Reader(text).value()))
        tried[(name, "")] = tried.get((name, ""), 0) + 1
        out.append(f"c{i} : {left} ≡ {term(Reader(answer).value())}\n"
                   f"unfolding Rattle.lemma_index.specs.cmp Rattle.lemma_wal.specs.frame_crc\nc{i} = refl\n\n")
    return "".join(out), len(lines), tried


def check(work, seed, text):
    """lemmas.sh makes a project from the crates' specs. The statements go beside lemma_core's own."""
    copy = work / f"seed{seed}"
    for crate in CRATES + ["lemma_core"]:
        for part in ("specs", "tests"):
            shutil.copytree(ENGINE / crate / part, copy / "engine" / crate / part)
    shutil.copytree(ENGINE / "tools", copy / "engine/tools")
    # Only the statements are of interest here, so the lemmas are left out.
    lemmas = copy / "engine/lemma_core/specs/Lemmas"
    shutil.rmtree(lemmas, ignore_errors=True)
    lemmas.mkdir()
    (copy / "engine/lemma_core/specs/Lemmas.antt").write_text("pub mod Agree\n")
    (lemmas / "Agree.antt").write_text(text)
    root = ENGINE.parent
    env = dict(os.environ)
    env.setdefault("ANTT", str(root / ".local/bin/checker"))
    env.setdefault("RATTLE", str(root / ".local/rattle-src"))
    env["ANTT_CACHE_DIR"] = str(copy / "cache")  # Nothing here is taken on trust from an earlier run.
    done = subprocess.run([str(copy / "engine/tools/lemmas.sh"), "lemma_core"], env=env, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return done.returncode, done.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--parts", action="store_true")
    parser.add_argument("--steps", type=int, default=40)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--keep", type=Path, help="leave the statements here")
    options = parser.parse_args()
    total, seen = 0, {}
    with tempfile.TemporaryDirectory(prefix="lemma-agree.") as folder:
        work = Path(folder)
        program = rust(work, options.parts)

        def one(seed):
            lines = subprocess.run([str(program), str(seed), str(options.steps)], check=True, text=True,
                                   stdout=subprocess.PIPE).stdout.splitlines()
            text, count, tried = (parts_statements if options.parts else statements)(lines)
            if options.keep:
                options.keep.mkdir(parents=True, exist_ok=True)
                (options.keep / f"Agree{seed}.antt").write_text(text)
            code, log = check(work, seed, text)
            admitted = re.search(r"Agree\.antt: (\d+) declaration\(s\) admitted, 0 rejected, 0 with holes", log)
            good = code == 0 and admitted and int(admitted[1]) == count + len(re.findall("^abbrev ", text, re.M))
            return seed, good, log, count, tried

        with ThreadPoolExecutor(options.jobs) as pool:
            for seed, good, log, count, tried in pool.map(one, range(options.seed, options.seed + options.rounds)):
                if not good:
                    print("\n".join(x for x in log.splitlines() if "Agree.antt" in x or x[:1] == " ")[:6000])
                    raise SystemExit(f"seed {seed}: AnTT refused a statement, so the contracts and the code differ, or this tool is out of date")
                total += count
                for key, n in tried.items():
                    seen[key] = seen.get(key, 0) + n
    for (name, kind), n in sorted(seen.items()):
        print(f"{n:7} {name}{': ' + kind if kind else ''}")
    print(f"{total} calls agree with the contracts")


if __name__ == "__main__":
    main()
