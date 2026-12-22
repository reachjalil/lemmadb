"""Run with python3 -m unittest discover -s proofs."""
import json
import tempfile
import unittest
from pathlib import Path

import record
import table

# `real` is the only theorem that the checker would read here.
COMMENTS = """\
-- in_line : 0 ≡ 1
{- A block can hold {- another one -} and goes on
pub in_block : 0 ≡ 1 -- up to here -}
mod _ (n : ℕ) where
  {-
mod _ (never : ⊥) where
  pub in_module : 0 ≡ 1
  -}
  -- What it says
  pub real : "{- no comment" ≡ text n -- pub at_end : 0 ≡ 1
  real = refl
"""


class Statements(unittest.TestCase):
    def test_only_what_the_checker_reads(self):
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "Some.antt"
            file.write_text(COMMENTS)
            found = table.statement(file, "real")
            self.assertEqual((found["line"], found["comment"], found["under"]), (10, "What it says", ["mod _ (n : ℕ) where"]))
            for name in ("in_line", "in_block", "in_module", "at_end"):
                with self.subTest(name=name), self.assertRaises(SystemExit):
                    table.statement(file, name)
            with self.assertRaisesRegex(SystemExit, "in_block only in a comment"):
                table.statement(file, "in_block")


class Evidence(unittest.TestCase):
    def setUp(self):
        self.results = {name: json.loads((table.RESULTS / f"{name}.json").read_text())
                        for name in ("theorems", "sources")}

    def test_wrong_check(self):
        self.results["sources"]["check"] = "host"
        self.assertFalse(table.fresh("sources", self.results))
        self.assertIn("sources.json contains a result for host", table.problems([], self.results))

    def test_changed_command(self):
        self.results["sources"]["command"] += " --other"
        self.assertFalse(table.fresh("sources", self.results))
        self.assertIn("sources ran a different command. Run proofs/record.py sources",
                      table.problems([], self.results))

    def test_stale_failure(self):
        self.results["sources"].update(reads={}, outcome="failed: test")
        self.assertIn("sources failed: test", table.problems([], self.results))

    def test_python_version_before_running_checks(self):
        for name in ("faults", "protocol", "sql-scripts", "sql-random", "corpus"):
            with self.subTest(name=name):
                self.assertTrue(record.needs_newer_python(name, (3, 9)))
                self.assertFalse(record.needs_newer_python(name, (3, 10)))
        self.assertFalse(record.needs_newer_python("host", (3, 9)))
