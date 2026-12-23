"""Run with python3 -m unittest discover -s proofs."""
import json
import tempfile
import unittest
from pathlib import Path

import record
import table

# The proof checker accepts all of this, and only `real` is a theorem.
SOURCE = """\
from Prim.Native.Nat use suc, zero, ℕ
from std.Path use sym, ◌≡◌

-- in_comment : zero ≡ suc zero
pub record Hope : Type 0 where
  in_record : zero ≡ suc zero

pub data Wish : Type 0 where
  in_data : zero ≡ suc zero → Wish

mod _ (n : ℕ) where -- Any number
  -- What it says
  pub real : zero ≡ n → n ≡ zero -- For this one
  real first = in_proof
    where
      in_proof : n ≡ zero
      in_proof = sym first
"""


class Statements(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.file = Path(folder.name) / "Some.antt"

    def test_only_a_theorem_counts(self):
        self.file.write_text(SOURCE)
        found = table.statement(self.file, "real")
        self.assertEqual((found["line"], found["comment"], found["under"]),
                         (13, "What it says", ["mod _ (n : ℕ) where -- Any number"]))
        with self.assertRaisesRegex(SystemExit, "0 theorems named in_comment"):
            table.statement(self.file, "in_comment")
        for name in ("in_record", "in_data", "in_proof"):
            with self.subTest(name=name), self.assertRaisesRegex(SystemExit, f"{name} is a part of"):
                table.statement(self.file, name)

    def test_no_block_comments(self):
        self.file.write_text("{-\n" + SOURCE + "-}\n")
        with self.assertRaisesRegex(SystemExit, "has a block comment"):
            table.statement(self.file, "real")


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

    def test_claim_about_the_program_needs_its_verdict(self):
        check, crates = record.CHECKS["rattle"], record.CRATES.split()
        claims = [it for it in json.loads((table.PROOFS / "claims.json").read_text())["claims"] if "program" in it]
        self.assertTrue(claims)
        good = {"name": claims[0]["program"], "accepted": True, "links": crates}
        for program, fits in [(good, True), ({}, False), ({**good, "accepted": False}, False),
                              ({**good, "name": "another"}, False), ({**good, "links": crates[1:]}, False)]:
            with self.subTest(program=program):
                said = {"check": "rattle", "command": record.recorded_command(check), "reads": record.digest(check.reads),
                        "outcome": "passed", "crates": {it: {"accepted": True, "open_goals": 0} for it in crates}, "program": program}
                wrong = [it for it in table.problems(claims, {"rattle": said}) if "no verdict" in it]
                self.assertEqual(wrong == [], fits)
                said["reads"] = {}
                self.assertIsNone(table.verified({"rattle": said}))

    def test_python_version_before_running_checks(self):
        for name in ("faults", "protocol", "sql-scripts", "sql-random", "corpus"):
            with self.subTest(name=name):
                self.assertTrue(record.needs_newer_python(name, (3, 9)))
                self.assertFalse(record.needs_newer_python(name, (3, 10)))
        self.assertFalse(record.needs_newer_python("host", (3, 9)))
