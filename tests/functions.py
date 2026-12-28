#!/usr/bin/env python3
"""Ask PostgreSQL 19 for the names of its functions, so that LemmaDB can tell a function that it lacks from a typo.

usage: functions.py [--check] [--bin FOLDER]

They go to crates/lemmadb/src/sql/functions.txt. Each name has the argument counts it accepts. A + means that more arguments can follow.
The list has each function that a query can call, and so none that takes
or gives something that only PostgreSQL's own source can use, and none that is for pg_upgrade alone. `--check` only
looks whether the file has these names.
"""
import argparse
import sys
import textwrap
from pathlib import Path

from servers import Postgres

FILE = Path(__file__).resolve().parent.parent / "crates/lemmadb/src/sql/functions.txt"
NAMES = """
SELECT proname::text COLLATE "C", string_agg(DISTINCT n::text || CASE WHEN provariadic <> 0 THEN '+' ELSE '' END,
       ',' ORDER BY n::text || CASE WHEN provariadic <> 0 THEN '+' ELSE '' END)
FROM pg_proc, generate_series(pronargs::int - pronargdefaults, pronargs::int) n
WHERE pronamespace = 'pg_catalog'::regnamespace AND proname NOT LIKE 'binary\\_upgrade\\_%'
  AND NOT ARRAY[prorettype] || proargtypes::oid[]
      && ARRAY['internal', 'cstring', 'trigger', 'event_trigger', 'language_handler']::regtype[]::oid[]
GROUP BY 1 ORDER BY 1
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="write nothing, and fail if a name is wrong or missing")
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    args = parser.parse_args()
    with Postgres(args.bin) as server:
        names = [f"{name}:{counts}" for name, counts in server.connect().rows(NAMES)]
    if not args.check:
        FILE.write_text(textwrap.fill(" ".join(names), 120) + "\n")
    known = FILE.read_text().split()
    if known != names:
        for name in sorted({*known} ^ {*names}):
            print(f"{name} is only in {'PostgreSQL' if name in names else FILE.name}")
        sys.exit("python3 tests/functions.py writes the file anew.")
    print(f"PostgreSQL has {len(names)} names of functions")


if __name__ == "__main__":
    main()
