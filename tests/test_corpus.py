"""Run with python3 -m unittest discover -s tests. It needs neither the network nor a server."""
import contextlib
import hashlib
import io
import tarfile
import tempfile
import unittest
from pathlib import Path

import corpus


def row(number, status="pass", ours=None, theirs=None, actual="tag: SELECT 1"):
    return {"file": "types/int4.sql", "statement": number, "line": number + 3, "status": status, "sql": "SELECT 1;",
            "sqlstate": ours, "expected_state": theirs, "actual": actual}


def compared(old, new, accepted=""):
    """What compare says and gives for two runs"""
    said = io.StringIO()
    with contextlib.redirect_stdout(said):
        count = corpus.compare(corpus.summed_up(old), corpus.summed_up(new), accepted)
    return count, said.getvalue()


class Corpus(unittest.TestCase):
    def test_ranges(self):
        for places, text in ([], ""), ([4], "4"), ([1, 2, 3, 7, 9, 10], "1-3 7 9-10"):
            self.assertEqual(corpus.ranges(places), text)
            self.assertEqual(corpus.numbers(text), places)

    def test_what_is_written_down(self):
        rows = [row(1), row(2, "unsupported", "0A000"), row(3, "error", None, "22003"),
                row(4, "fail", actual="connection failure: timed out")]
        result = corpus.summed_up(rows)
        self.assertEqual(list(result["counts"].values()), [4, 1, 1, 1, 1])
        file = result["files"]["types/int4"]
        self.assertEqual(file["which passed"], "1")
        self.assertEqual(file["missed"], ["2 5 0A000 ok SELECT 1;", "3 6 ok 22003 SELECT 1;", "4 7 none ok SELECT 1;"])

    def test_a_lost_statement(self):
        old, new = [row(1), row(2), row(3, "fail")], [row(1), row(2, "error", "42P01"), row(3)]
        count, said = compared(old, new)
        self.assertEqual(count, 1)
        self.assertIn("1 statements pass that didn't in the record, and 1 no longer do.", said)
        self.assertIn("LOST: types/int4 2 5 42P01 ok SELECT 1;", said)
        self.assertEqual(compared(old, old)[0], 0)

    def test_a_loss_that_is_accepted(self):
        old, new = [row(1), row(2)], [row(1, "fail"), row(2, "fail")]
        count, said = compared(old, new, "# why\ntypes/int4 2  The table is there now.\n")
        self.assertEqual(count, 1)
        self.assertIn("types/int4 2  The table is there now.", said)

    def test_a_file_that_has_changed(self):
        packed = io.BytesIO()
        with tarfile.open(fileobj=packed, mode="w:gz") as files:
            for name in "tests/a", "tests/b":
                member = tarfile.TarInfo(f"rattledb-1/{name}")
                member.size = 2
                files.addfile(member, io.BytesIO(b"ab"))
        right = f"{hashlib.sha256(b'ab').hexdigest()}  tests/a\n"
        with tempfile.TemporaryDirectory() as folder:
            corpus.unpack(packed.getvalue(), right, Path(folder))
            # Only what the list names gets there.
            self.assertEqual([it.name for it in Path(folder, "tests").iterdir()], ["a"])
            for wrong in right.replace("tests/a", "tests/c"), f"{'0' * 64}  tests/a\n":
                with self.assertRaises(SystemExit):
                    corpus.unpack(packed.getvalue(), wrong, Path(folder))


if __name__ == "__main__":
    unittest.main()
