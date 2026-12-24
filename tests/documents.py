#!/usr/bin/env python3
"""Check that what the documents name is there: files, headings, functions and checks.

usage: documents.py

It reads every Markdown file but the web site's. A link has to lead to a file, and its #part to a heading.
A path in `code` has to be there too, and may leave out its first folders, as sql/parse.rs does. A name in
`code` with an underscore or :: in it has to occur in the source, and after ./check comes one of its modes.
So no document can outlive what it tells about. Blocks between ``` are left out, since they may show what
isn't there yet. Only the tasks in PROMPTS.md are read too: `code` in them is what an agent has to find.
"""
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Files of Rattle's own repository, and files that only a build or a run makes
ELSEWHERE = ("anthropics/", "antt/", "rattle/", "skills/antt/", "skills/rattle/", ".local/", "target/",
             "benchmarks/results")
# Words that stand for any name, as in tests/sql/NAME.sql
ANY = {"CRATE", "NAME", "FILE", "FOLDER", "CHECK"}
# Names of other programs that the source has no reason to mention
FOREIGN = {"pg_ctl"}
ENDINGS = re.compile(r".+\.(md|rs|rt|antt|py|sh|sql|out|json|toml|yml|yaml|patch|lock)")
NAME = re.compile(r"[A-Za-z_]\w*(?:::\w+)+|[A-Za-z]\w*_\w+")


def files():
    """What git keeps here, and what is new and not ignored."""
    words = ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    names = subprocess.run(words, cwd=ROOT, check=True, capture_output=True, text=True).stdout.split("\0")
    return [ROOT / name for name in names if name and (ROOT / name).is_file()]


def prose(document):
    """The text without its ``` blocks, with every line still at its number."""
    if document == ROOT / "PROMPTS.md":
        return document.read_text()
    return re.sub(r"(?ms)^ *```.*?^ *```", lambda block: "\n" * block[0].count("\n"), document.read_text())


def headings(document):
    """The names that GitHub gives a document's headings."""
    lines = re.findall(r"(?m)^#+ +(.+?) *$", prose(document))
    return {re.sub(r"[^\w\- ]", "", line.lower()).replace(" ", "-") for line in lines}


def is_path(word):
    """Whether a word means a file or folder here."""
    if not re.fullmatch(r"\.?[\w.-]+(/[\w.-]+)*/?", word) or word.startswith(ELSEWHERE):
        return False
    if ANY & {part.split(".")[0] for part in word.split("/")}:
        return False
    return "/" in word and re.search("[a-z]", word) is not None or ENDINGS.fullmatch(word) is not None


def ends(path):
    """The path from the top, and the same without its first folder, its first two, and so on"""
    return {"/".join(path.parts[at:]) for at in range(len(path.parts))}


def wrong_links(line, document):
    for target in re.findall(r"\]\(([^)\s]+)\)", line):
        path, _, part = target.partition("#")
        file = document.parent / path if path else document
        if re.match(r"[a-z]+:", target):
            continue
        if not file.exists():
            yield f"the link {target} leads nowhere"
        elif part and file.suffix == ".md" and part not in headings(file):
            yield f"{path or 'this document'} has no heading #{part}"


def wrong_names(line, document, places, known, modes):
    for code in re.findall(r"`([^`]+)`", line):
        for word in re.sub(r"[(),;]", " ", code).split():
            path = word.removeprefix("./").rstrip("/")
            if is_path(word.removeprefix("./")) and path not in places and not (document.parent / path).exists():
                yield f"there is no {word}"
        for name in NAME.findall(re.sub(r"\S*/\S*", " ", code)):
            if name not in FOREIGN and not all(part in known for part in name.split("::")):
                yield f"nothing in the source is called {name}"
    for mode in re.findall(r"\./check ([a-z]+)\b", line):
        if mode not in modes and f"`./check {mode}" in line:
            yield f"./check has no mode {mode}"


def main():
    every = files()
    documents = [file for file in every if file.suffix == ".md" and "site" not in file.relative_to(ROOT).parts]
    places, known = set(), set()
    for file in every:
        path = file.relative_to(ROOT)
        places.update(*(ends(place) for place in [path, *path.parents]))
        if file.suffix != ".md":
            known.update(re.findall(r"\w+", file.read_text(errors="ignore")))
    modes = set(re.findall(r"(?m)^#   \./check ([a-z]+)", (ROOT / "check").read_text()))
    wrong = 0
    for document in documents:
        for number, line in enumerate(prose(document).splitlines(), 1):
            for problem in [*wrong_links(line, document), *wrong_names(line, document, places, known, modes)]:
                print(f"{document.relative_to(ROOT)}:{number}: {problem}")
                wrong += 1
    if wrong:
        sys.exit(f"{wrong} things are named that aren't there. FOREIGN in tests/documents.py is for names of others.")
    print(f"{len(documents)} documents, and all that they name is there")


if __name__ == "__main__":
    main()
