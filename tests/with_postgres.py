#!/usr/bin/env python3
"""Run a command beside a new PostgreSQL 18, whose address it finds in POSTGRES.

usage: with_postgres.py COMMAND...

So the tests of the protocol can ask PostgreSQL in place of LemmaDB, which shows that they expect the right thing:
python3 tests/with_postgres.py cargo test --package lemmadb --test wire -- --skip lemmadb
"""
import os
import subprocess
import sys

from servers import Postgres

if len(sys.argv) < 2:
    sys.exit(__doc__)
with Postgres() as server:
    done = subprocess.run(sys.argv[1:], env={**os.environ, "POSTGRES": f"127.0.0.1:{server.port}"})
sys.exit(done.returncode)
