#!/usr/bin/env python3
"""Run a small program with each driver against LemmaDB, or against PostgreSQL 18 to check the programs themselves.

usage: run.py [DRIVER ...] [--postgres] [--program PATH] [--bin FOLDER]

This installs nothing. Before the first time:
  node-postgres    npm install                        in tests/drivers/node-postgres
  psycopg          pip install -r requirements.txt    in tests/drivers/psycopg
Cargo and Go fetch tokio-postgres and pgx by themselves.
"""
import argparse
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from servers import LemmaDB, Postgres, lemmadb_program  # noqa: E402

COMMANDS = {
    "node-postgres": ["node", "test.js"],
    "psycopg": [sys.executable, "test.py"],
    "tokio-postgres": ["cargo", "run", "--quiet"],
    "pgx": ["go", "run", "."],
}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("drivers", nargs="*", metavar="DRIVER", help=f"any of {', '.join(COMMANDS)}")
    parser.add_argument("--postgres", action="store_true")
    parser.add_argument("--program", help="the lemmadb program, which is built if this is left out")
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    args = parser.parse_args()
    unknown = set(args.drivers) - set(COMMANDS)
    if unknown:
        parser.error(f"there is no program for {', '.join(sorted(unknown))}")
    failed = []
    with Postgres(args.bin) if args.postgres else LemmaDB(lemmadb_program(args.program)) as server:
        url = f"postgresql://postgres@127.0.0.1:{server.port}/postgres"
        for name in args.drivers or COMMANDS:
            done = subprocess.run(COMMANDS[name], cwd=HERE / name, env={**os.environ, "DATABASE_URL": url})
            if done.returncode:
                failed.append(name)
    if failed:
        sys.exit(f"failed with {server.name}: {', '.join(failed)}")


if __name__ == "__main__":
    main()
