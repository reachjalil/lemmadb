#!/usr/bin/env python3
"""Write proofs/README.md and proofs/statements.json from claims.json, results/ and the sources.

usage: table.py             writes both
       table.py --check     writes nothing, and fails if something doesn't fit

It doesn't fit if a named theorem isn't in its file, if a named result or test isn't there, if a
result didn't pass or is about other sources than those here, or if one of the two files is out of
date. So no number and no statement in them is typed by hand, or grows old without a word.
"""
import json
import re
import sys
from pathlib import Path

from record import CHECKS, RESULTS, ROOT, digest

PROOFS = ROOT / "proofs"
AREAS = ["rows", "keys", "visibility", "isolation", "locks", "waiting", "indexes", "operators", "queries",
         "log", "recovery", "cleaning", "sql", "storage", "protocol"]
LABELS = {
    "proved-code": "The Rattle compiler accepted the function against its contract, with no goal left open.",
    "proved-design": "Rattle's proof checker, AnTT, accepted a theorem about the definitions that the contracts name. "
                     "It says that the design is right, and not that the code follows it.",
    "tested": "Compared with PostgreSQL, random tests, planted bugs or crash tests.",
    "trusted": "Taken as given: Rattle and its checker, rustc, the Rust around the engine, the operating system, "
               "the processor and the disk.",
    "missing": "Not supported yet.",
}


# ---- Statements, as they stand in the source

def indent(line):
    return len(line) - len(line.lstrip(" "))


def statement(file, name):
    """A theorem's own text, its place, the comment above it, and the parameters that it stands under."""
    lines = (ROOT / file).read_text().splitlines()
    begins = re.compile(rf" *(?:pub )?{re.escape(name)}(?= :|$)")
    starts = [at for at, line in enumerate(lines[:-1])
              if begins.match(line) and (" :" in line or lines[at + 1].lstrip().startswith(":"))]
    if len(starts) != 1:
        raise SystemExit(f"{file} has {len(starts)} theorems named {name}")
    start = starts[0]
    depth = indent(lines[start])
    top, end = start, start + 1
    while end < len(lines) and lines[end].strip() and indent(lines[end]) > depth:
        end += 1
    while re.match(r" *-- ", lines[top - 1]) and indent(lines[top - 1]) == depth:
        top -= 1
    # A theorem in a block has the parameters of every block around it.
    under = []
    for at in range(start - 1, -1, -1):
        if depth and lines[at].strip() and indent(lines[at]) < depth:
            depth = indent(lines[at])
            last = next(it for it in range(at, start) if lines[it].endswith("where"))
            under.insert(0, "\n".join(lines[at:last + 1]))
    return {"name": name, "file": file, "line": start + 1, "statement": "\n".join(lines[start:end]),
            "comment": " ".join(it.strip().removeprefix("-- ") for it in lines[top:start]), "under": under}


# ---- What has to fit

def problems(claims, results):
    ids = [claim["id"] for claim in claims]
    yield from (f"two claims are named {it}" for it in sorted({it for it in ids if ids.count(it) > 1}))
    for claim in claims:
        name, label = claim["id"], claim["label"]
        if claim["area"] not in AREAS or label not in LABELS:
            yield f"{name} has an area or a label that isn't in the lists"
        if label.startswith("proved") and not claim["theorems"]:
            yield f"{name} names no theorem"
        if label == "tested" and not claim["tests"]:
            yield f"{name} names no test"
        if any(not re.fullmatch(r"engine/\w+/specs/.*\.antt", it["file"]) for it in claim["theorems"]):
            yield f"{name} names a file that the proof checker doesn't see"
    named = {it for claim in claims for it in claim["tests"]} | {"theorems", "sources"}
    for it in sorted(named - set(results)):
        if not (ROOT / it).is_file():
            yield f"there is no result or test {it}"
    for name, result in results.items():
        if name not in CHECKS:
            yield f"record.py has no check for the result {name}"
        elif result["outcome"] != "passed":
            yield f"{name} {result['outcome']}"
        elif result["reads"] != digest(CHECKS[name].reads):
            yield f"{name} is about other sources than those here. Run proofs/record.py {name}"


# ---- The page

def checks(results):
    yield "| Check | Question | Counted | Outcome |"
    yield "|---|---|---|---|"
    for name, check in CHECKS.items():
        if it := results.get(name):
            counted = ", ".join(f"{n:,} {what}" for what, n in it["counts"].items() if isinstance(n, int))
            yield f"| [{name}](results/{name}.json) | {check.asks} | {counted} | {it['outcome']}, {it['date'][:10]} |"
        else:
            yield f"| {name} | {check.asks} | | **no result** |"
    yield "| rattle | Does the Rattle compiler accept the engine's code against its contracts? | | **no result** |"


def rests_on(claim, lines, results):
    theorems = [f"[{it['name']}](../{it['file']}#L{lines[it['file'], it['name']]})" for it in claim["theorems"]]
    tests = [f"[{it}](results/{it}.json)" if it in results else f"{it} (**no result**)" if it in CHECKS
             else f"[{Path(it).name}](../{it})" for it in claim["tests"]]
    kinds = {"Theorems": theorems, "Tests": tests}
    return "<br>".join(f"{kind}: {', '.join(them)}" for kind, them in kinds.items() if them) or "Nothing"


def area(name, claims, lines, results):
    yield from ("", f"## {'SQL' if name == 'sql' else name.capitalize()}", "")
    if claims:
        yield from ("| Claim, and what exactly it means | | Rests on |", "|---|---|---|")
    else:
        yield "Nothing is claimed yet."
    for it in claims:
        yield f"| **{it['says']}**<br>{it['means']} | {it['label']} | {rests_on(it, lines, results)} |"


def page(said, lines, results):
    claims = said["claims"]
    count = {label: sum(it["label"] == label for it in claims) for label in LABELS}
    machines = " and ".join(sorted({it["machine"] for it in results.values()})) or "not there"
    minutes = sum(it["seconds"] for it in results.values()) / 60
    text = [
        "<!-- Written by proofs/table.py from claims.json and results/. Change those, and run it again. -->",
        "", "# What is known about LemmaDB, and how", "",
        "LemmaDB is a research preview. This is the one list of what the project says about itself: each claim in a",
        "sentence, the exact condition for it, and what it rests on.",
        "", "## Five words", "", "| Word | Meaning | Claims |", "|---|---|---|",
        *(f"| {label} | {meaning} | {count[label]} |" for label, meaning in LABELS.items()),
        "", "Nothing is proved-code, because no Rattle compiler has accepted the engine. It runs only on x86-64 Linux",
        "with AVX2, where `engine/tools/verify.py` would ask it.",
        "", "## What was run", "", *checks(results),
        "", f"The machine was {machines}. A declaration is a definition or a theorem.",
    ]
    if proof := results.get("theorems"):
        text += [
            f"The proof checker came from [Rattle](https://github.com/anthropics/rattle) at {proof['versions']['rattle'][:12]}, and",
            "started with an empty cache, so that it took nothing on trust from an earlier run. It works out numbers,",
            "characters and strings by itself, which no proof covers.",
        ]
        if "Linux x86_64" not in proof["machine"]:
            text.append("Its authors stand by its answers on x86-64 Linux only, and this machine was another one.")
    for name in AREAS:
        text += area(name, [it for it in claims if it["area"] == name], lines, results)
    return "\n".join([
        *text, "", "## Known gaps", "", *(f"- {gap}" for gap in said["gaps"]),
        "", "## Check it all", "", "```sh", "python3 proofs/record.py && python3 proofs/table.py", "```", "",
        "`record.py` runs every check above and writes `results/`, and `table.py` writes this page from them. The",
        f"checks took {minutes:.0f} minutes on this machine, which had other work to do. They need Rust, Python, the",
        "programs of PostgreSQL 18 in `PG_BIN`, Rattle's proof checker in `ANTT` and Rattle's source in `RATTLE`.",
        "`record.py --list` says what there is, and `record.py CHECK` runs one.", "",
        "`table.py --check` needs only Python. It fails if a claim names a theorem or a result that isn't there, if a",
        "source has changed since it was checked, or if this page says something else than the results.", "",
        "[statements.json](statements.json) has the exact statement of every theorem that is named here.", ""])


def main():
    if sys.argv[1:] not in ([], ["--check"]):
        raise SystemExit(__doc__)
    said = json.loads((PROOFS / "claims.json").read_text())
    results = {path.stem: json.loads(path.read_text()) for path in sorted(RESULTS.glob("*.json"))}
    named = {(it["file"], it["name"]): it for claim in said["claims"] for it in claim["theorems"]}
    theorems = [statement(*it) for it in named]
    lines = {(it["file"], it["name"]): it["line"] for it in theorems}
    files = {
        "README.md": page(said, lines, results),
        "statements.json": json.dumps({"theorems": theorems}, indent=2, ensure_ascii=False) + "\n",
    }
    wrong = list(problems(said["claims"], results))
    for name, text in files.items():
        path = PROOFS / name
        if not sys.argv[1:]:
            path.write_text(text)
        elif not path.is_file() or path.read_text() != text:
            wrong.append(f"proofs/{name} is out of date. Run proofs/table.py")
    print(*wrong, f"{len(said['claims'])} claims, {len(theorems)} theorems, {len(results)} results, {len(wrong)} problems", sep="\n")
    raise SystemExit(1 if wrong and sys.argv[1:] else 0)


if __name__ == "__main__":
    main()
