#!/usr/bin/env python3
"""Ask PostgreSQL 19 for the columns of the tables of its catalog, and write them to crates/lemmadb/src/sql/system.txt.

usage: system.py [--check] [--bin FOLDER]

Each table there has a paragraph. The first line is its name and its number, and then come its columns with their types.
What stands behind a `=` is the value that each row of LemmaDB has there, and it stays as it is. A line with a `|` is a
row that every database has, without the columns that have a `=`. The first word in it says which row, and the others are
asked for. So to add a table or a row, write its first line or its first word, and run this. The lines with a `>` are the
query of a view, which has the columns without a `=`. They stay as they are. A name with `()` is a function that gives
such rows. The last paragraph has the tables that LemmaDB lacks. `--check` only looks whether PostgreSQL says the same.
"""
import argparse
import difflib
import re
import sys
import textwrap
from pathlib import Path

from servers import Postgres

FILE = Path(__file__).resolve().parent.parent / "crates/lemmadb/src/sql/system.txt"
COLUMNS = """
SELECT c.oid, a.attname, coalesce(d.typname, format_type(a.atttypid, a.atttypmod)), t.typname
FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid JOIN pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_type d ON d.oid = t.oid AND d.typtype = 'd'
WHERE c.oid = '{}'::regclass AND a.attnum > 0 ORDER BY a.attnum
"""
FUNCTION = """
SELECT p.oid, it.name, format_type(t.oid, NULL), t.typname
FROM pg_proc p, unnest(p.proargnames, p.proallargtypes) WITH ORDINALITY it (name, type, place) JOIN pg_type t ON t.oid = type
WHERE proname || '()' = '{}' ORDER BY place
"""
ALL = """
SELECT c.relname FROM pg_class c WHERE c.relkind IN ('r', 'v') AND c.relnamespace = 'pg_catalog'::regnamespace
UNION ALL SELECT 'information_schema.' || c.relname FROM pg_class c
WHERE c.relkind = 'v' AND c.relnamespace = 'information_schema'::regnamespace ORDER BY 1
"""


def value(column, kind):
    """The text of a column in a row, which has no blanks. pg_proc has the names of functions."""
    text = f"{column}::oid" if kind == "regproc" else column
    return f"coalesce(nullif(replace({text}::text, ' ', ','), ''), '''''')"


def view_ids(tables):
    """The numbers LemmaDB assigns to catalog views must be unique in the initdb range."""
    seen, views = set(), {}
    for table in tables:
        first = table.splitlines()[0].split()
        if len(first) != 2 or first[0].endswith("()") or not 12000 <= int(first[1]) < 16384:
            continue
        name, oid = first
        if oid in seen or name in views:
            raise ValueError(f"Duplicate catalog view or number: {name} {oid}")
        views[name] = oid
        seen.add(oid)
    return views


def paragraph(server, old, functions, views):
    """What PostgreSQL says about the table of this paragraph. pg_proc comes last, with the functions that the others name."""
    first, *lines = old.splitlines()
    name = first.split()[0]
    schema = "" if "." in name else "pg_catalog."
    asked = server.rows(FUNCTION.format(name) if name.endswith("()") else COLUMNS.format(schema + name))
    fixed = dict(re.findall(r'(\w+) [^,=]+=(\'[^\']*\'|[^,\s]+)', " ".join(line for line in lines if line[0] == " ")))
    columns = [f"{column} {kind}" + (f"={fixed[column]}" if column in fixed else "") for _, column, kind, _ in asked]
    text = textwrap.fill(", ".join(columns), 118, initial_indent="  ", subsequent_indent="  ", break_on_hyphens=False)
    free = [(column, kind) for _, column, _, kind in asked if column not in fixed]
    keys = sorted(functions, key=int) if name == "pg_proc" else [line.split()[1] for line in lines if line.startswith("|")]
    rows = []
    for key in keys:
        what = ", ".join(value(column, kind) for column, kind in free)
        [row] = server.rows(f"SELECT {what} FROM {schema}{name} WHERE {free[0][0]} = '{key}'")
        functions.update(part for (_, kind), part in zip(free, row) if kind == "regproc" and part != "0")
        rows.append("| " + " ".join("NULL" if part is None else part for part in row))
    query = [line for line in lines if line.startswith(">")]
    oid = asked[0][0] if schema else "0"
    # initdb allocates view IDs in creation order. Keep our ID only if this is the same pg_catalog view.
    if name in views and views[name][1] == oid:
        oid = views[name][0]
    return "\n".join([f"{name} {oid}", text, *query, *rows])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="write nothing, and fail if something is wrong")
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    args = parser.parse_args()
    old = FILE.read_text()
    *tables, _ = old.strip().split("\n\n")
    with Postgres(args.bin) as running:
        server = running.connect()
        # User-defined domains and enums add these routines to pg_type at query time.
        functions = {oid for oid, in server.rows(
            "SELECT oid FROM pg_proc WHERE pronamespace=11 AND proname IN ('enum_in','enum_out','enum_recv','enum_send','domain_in','domain_recv')"
        )}
        local = view_ids(tables)
        actual = server.rows("SELECT relname, oid FROM pg_class WHERE relnamespace = 'pg_catalog'::regnamespace "
                             "AND relkind = 'v' AND oid >= 12000 AND oid < 16384")
        views = {name: (local[name], oid) for name, oid in actual if name in local}
        ordered = sorted(tables, key=lambda it: it.startswith("pg_proc "))
        new = [paragraph(server, table, functions, views) for table in ordered]
        new.sort(key=lambda it: it.split()[0])
        there = {table.split()[0] for table in tables}
        missing = [name for name, in server.rows(ALL) if name not in there]
    new.append("missing\n" + textwrap.fill(" ".join(missing), 118, initial_indent="  ", subsequent_indent="  "))
    text = "\n\n".join(new) + "\n"
    if not args.check:
        FILE.write_text(text)
    elif text != old:
        sys.stdout.writelines(difflib.unified_diff(old.splitlines(True), text.splitlines(True), FILE.name, "PostgreSQL"))
        sys.exit("python3 tests/system.py writes the file anew.")
    print(f"PostgreSQL has the columns of these {len(new) - 1} tables")


if __name__ == "__main__":
    main()
