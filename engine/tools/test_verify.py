"""Run with python3 -m unittest discover -s engine/tools. It needs no Rattle compiler."""
import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import verify

BUILT = f"{verify.PROGRAM}/{verify.PROGRAM}"


def both(text):
    """The verdict, and the copy of it that a build gives"""
    return {f"{BUILT}.verdict": text, BUILT: text}


def script(crates=verify.CRATES, status=0):
    """A program that ends with this status, and has a function of each of these crates in it"""
    return f"#!/bin/sh\nexit {status}\n" + "".join(f"\0{it}::call" for it in crates) + "\0"


class Compiler(verify.Run):
    """One that only says how a build ended. The files that a build makes are there already."""

    def __init__(self, folder, status, files):
        super().__init__(folder, folder, 1)
        self.status = status
        for name, text in files.items():
            path = self.binaries() / verify.STAGED / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)

    def bazel(self, name, verb, *words):
        return self.status, "error: a goal is open" if self.status else "", 0

    def binaries(self):
        return self.out / "bin"


class Program(unittest.TestCase):
    def judged(self, files, status=0, goals=()):
        few = mock.patch.object(verify, "inputs", lambda: [b"", b"a call"])
        with tempfile.TemporaryDirectory() as folder, few, contextlib.redirect_stdout(io.StringIO()) as said:
            verify.program(Compiler(Path(folder), status, files), {verify.PROGRAM: list(goals)})
            return json.loads((Path(folder) / "program.json").read_text()), said.getvalue()

    def test_verdict(self):
        result, said = self.judged(both(script()))
        self.assertTrue(result["accepted"])
        self.assertEqual(result["links"], verify.CRATES)
        self.assertIn("ensures { result ≡ 0 }", result["contract"])
        self.assertIn(": VERDICT\n", said)

    def test_no_verdict(self):
        some = verify.CRATES[1:]
        for why, files, status, goals in [
                ("REFUSED: error: a goal is open", both(script()), 1, []),
                ("not tried, since goals are open", both(script()), 0, [("run", "returns")]),
                ("isn't lemma_restart.verdict", {BUILT: script()}, 0, []),
                ("isn't lemma_restart.verdict", {**both(script()), BUILT: script() + "changed"}, 0, []),
                ("assumes an axiom", {**both(script()), "lemma_row/lemma_row.axioms": "it"}, 0, []),
                ("ended with the statuses [1, 1]", both(script(status=1)), 0, []),
                (f"has functions of {', '.join(some)} alone", both(script(some)), 0, []),
                ("has functions of no crate alone", both(script([]) + "lemma_wal::TABLE\0"), 0, [])]:
            with self.subTest(why=why):
                result, said = self.judged(files, status, goals)
                self.assertFalse(result["accepted"])
                self.assertIn(why, said)
                self.assertNotIn(": VERDICT\n", said)


if __name__ == "__main__":
    unittest.main()
