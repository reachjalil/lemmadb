"""Run with python3 -m unittest discover -s proofs."""
import json
import unittest

import record
import table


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
