#!/usr/bin/env python3
"""Run the scripts in tests/sql through psql, and show where LemmaDB answers unlike PostgreSQL 19.

usage: compare.py [NAME ...] [--program PATH] [--bin FOLDER]
       compare.py [NAME ...] --postgres [--bin FOLDER]

NAME is a script without its .sql, and all of them run if none is named. Beside each script is an .out
file with what psql printed against a real PostgreSQL. `--postgres` makes those files anew, and nobody
changes them by hand.

differences.sql has what LemmaDB does otherwise on purpose. It has two .out files, one from each database.
`--accept` makes LemmaDB's anew.
"""
import argparse
import difflib
import re
import subprocess
import sys
from contextlib import nullcontext
from pathlib import Path

from servers import ENVIRONMENT, LemmaDB, Postgres, lemmadb_program, postgres_program

HERE = Path(__file__).resolve().parent
# psql prints an error's SQLSTATE only together with all else that the server says about it. These two are about
# PostgreSQL's own source, and about what it was doing.
HIDDEN = re.compile("LOCATION:  |CONTEXT:  (?!JSON data)")


def printed(psql, server, script):
    """What psql prints for a script: each statement, and what came back."""
    words = [psql, "-X", "-a", "-q", "-v", "VERBOSITY=verbose", "-h", "127.0.0.1", "-p", str(server.port),
             "-U", "postgres", "-d", "postgres"]
    server.connect().close()  # This waits until there is a free port for psql too.
    with open(script) as source:
        done = subprocess.run(words, stdin=source, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=ENVIRONMENT)
    output = done.stdout.decode(errors="replace")
    if output.startswith("psql: error: connection"):
        sys.exit(output)
    lines = output.splitlines(keepends=True)
    return "".join(line for line in lines if not HIDDEN.match(line))


def out_file(script, name):
    """The answers of the database with this name. Only the differences have a file for each."""
    return script.with_suffix(f".{name.lower()}.out" if script.stem == "differences" else ".out")


def record(psql, folder, scripts):
    with Postgres(folder) as shared:
        for script in scripts:
            # A concurrent refresh can leave pg_temp schemas after the session closes.
            # Inspect the initial set of schemas in a fresh cluster.
            with (Postgres(folder) if script.stem == "information_schema" else nullcontext(shared)) as server:
                server.connect().rows("DROP SCHEMA public CASCADE; CREATE SCHEMA public")
                out_file(script, server.name).write_text(printed(psql, server, script))
            print(f"wrote {out_file(script, server.name).relative_to(HERE)}")


def compare(psql, program, scripts, accept):
    """Shows each difference, and gives the number of scripts that have one."""
    wrong = 0
    for script in scripts:
        with LemmaDB(program) as server:
            ours = printed(psql, server, script)
        wanted = out_file(script, LemmaDB.name)
        if accept and script.stem == "differences":
            wanted.write_text(ours)
        theirs = wanted.read_text()
        print(f"{'same  ' if ours == theirs else 'DIFFERS'} {script.stem}")
        if ours != theirs:
            wrong += 1
            names = (f"{wanted.relative_to(HERE)}", "LemmaDB")
            sys.stdout.writelines(difflib.unified_diff(theirs.splitlines(True), ours.splitlines(True), *names, n=4))
    return wrong


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("names", nargs="*", metavar="NAME")
    parser.add_argument("--postgres", action="store_true", help="make the .out files anew")
    parser.add_argument("--accept", action="store_true", help="take LemmaDB's side of differences.sql as it is")
    parser.add_argument("--program", help="the lemmadb program, which is built if this is left out")
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    args = parser.parse_args()
    scripts = sorted((HERE / "sql").glob("*.sql")) + [HERE / "differences.sql"]
    if args.names:
        scripts = [script for script in scripts if script.stem in args.names]
    psql = postgres_program("psql", args.bin)
    if args.postgres:
        record(psql, args.bin, scripts)
        return
    wrong = compare(psql, lemmadb_program(args.program), scripts, args.accept)
    if wrong:
        sys.exit(f"{wrong} of {len(scripts)} scripts differ")
    print(f"all {len(scripts)} scripts give the same")


if __name__ == "__main__":
    main()
