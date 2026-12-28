"""Run with python3 -m unittest discover -s tests. It needs neither the network nor a server."""
import contextlib
import gzip
import hashlib
import io
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError, URLError

import corpus
from client import Answer


def row(number, status="pass", ours=None, theirs=None, actual="tag: SELECT 1"):
    return {"file": "types/int4.sql", "statement": number, "line": number + 3, "status": status, "sql": "SELECT 1;",
            "sqlstate": ours, "expected_state": theirs, "actual": actual}


def compared(old, new, accepted=""):
    """What compare says and gives for two runs"""
    said = io.StringIO()
    with contextlib.redirect_stdout(said):
        count = corpus.compare(corpus.summed_up(old, []), corpus.summed_up(new, []), accepted)
    return count, said.getvalue()


def error(code):
    return Answer(error={"C": code, "M": "It says why", "H": "A hint counts for nothing"})


class Fake:
    """A server and its only session. It gives the answers that it was told, and keeps all that it was asked."""

    def __init__(self, answers):
        self.answers, self.asked, self.status, self.notices = answers, [], "I", []

    def connect(self):
        return self

    def close(self):
        pass

    def ask(self, sql, *, stdin=None):
        self.stdout = b""
        self.asked.append(sql)
        answer = self.answers[sql].pop(0) if sql in self.answers else Answer(sql)
        self.status = {"BEGIN": "T", "ROLLBACK": "I"}.get(sql, self.status)
        if self.status == "T" and (answer.error or sql == "SELECT 1/0"):
            self.status = "E"
        return [answer]


class Corpus(unittest.TestCase):
    def test_live_answers(self):
        def miss(n, lines, code=None):
            return dict(row(n, "fail", code), differences=lines)
        # A pass on either side means the full answer equals the same saved transcript.
        one = ["columns: a (text)", "one"]
        two = ["columns: a (text)", "two"]
        ours = [row(1), row(2), miss(3, one), miss(4, one), miss(5, one), miss(6, ["error"], "0A000")]
        pg = [row(1), miss(2, one), row(3), miss(4, one), miss(5, two), row(6)]
        self.assertEqual([it["status"] for it in corpus.live_rows(ours, pg)],
                         ["pass", "fail", "fail", "pass", "fail", "unsupported"])
        for broken in ([], [row(2)], [dict(row(1), actual="connection failure: timeout")]):
            with self.assertRaises(SystemExit):
                corpus.live_rows([row(1)], broken)

    def test_references_cannot_be_mixed(self):
        old = corpus.summed_up([row(1)], [])
        new = corpus.summed_up([row(1)], [])
        new["corpus"]["reference"] = "19.0"
        with self.assertRaisesRegex(SystemExit, "reference"):
            corpus.compare(old, new, "")

    def test_ranges(self):
        for places, text in ([], ""), ([4], "4"), ([1, 2, 3, 7, 9, 10], "1-3 7 9-10"):
            self.assertEqual(corpus.ranges(places), text)
            self.assertEqual(corpus.numbers(text), places)

    def test_what_is_written_down(self):
        rows = [row(1), row(2, "unsupported", "0A000"), row(3, "error", None, "22003"),
                row(4, "fail", actual="connection failure: timed out")]
        result = corpus.summed_up(rows, [])
        self.assertEqual(list(result["counts"].values()), [4, 1, 1, 1, 1, 0])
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

    def test_a_statement_that_is_gone(self):
        self.assertEqual(compared([row(1), row(2)], [row(1)])[0], 1)

    def test_a_loss_that_is_accepted(self):
        old, new = [row(1), row(2)], [row(1, "fail"), row(2, "fail")]
        count, said = compared(old, new, "# why\n\ntypes/int4 2  The table is there now.\n")
        self.assertEqual(count, 1)
        self.assertIn("- types/int4 2: The table is there now.", said)
        # It needs a reason, and has to be a loss.
        self.assertEqual(compared(old, new, "types/int4 1  Why\ntypes/int4 2 \n")[0], 1)
        count, said = compared(old, old, "types/int4 2  The table is there now.\n")
        self.assertEqual(count, 1)
        self.assertIn("NOT WORSE: types/int4 2", said)

    def beside(self, statements, ours, theirs):
        """Which statements get another answer from the second server, and all that it was asked"""
        rows = [{**row(number), "sql": sql} for number, sql in enumerate(statements, 1)]
        ours, theirs = Fake(ours), Fake(theirs)
        return [it["sql"] for it in corpus.differences(rows, ours, theirs)], theirs.asked

    def test_differences(self):
        refused, failed = error("0A000"), error("42P01")
        # PostgreSQL doesn't hear of what LemmaDB refuses, so READ finds no table in both.
        self.assertEqual(self.beside(["MAKE", "READ"], {"MAKE": [refused], "READ": [failed]}, {"READ": [failed]}),
                         ([], ["BEGIN", "READ", "ROLLBACK"]))
        # In a transaction, all that comes after a refusal fails in both.
        self.assertEqual(self.beside(["BEGIN", "MAKE", "READ"], {"MAKE": [refused]}, {}),
                         ([], ["BEGIN", "SELECT 1/0", "READ"]))
        # What only LemmaDB fails to do is taken back.
        self.assertEqual(self.beside(["ADD"], {"ADD": [failed]}, {}), (["ADD"], ["BEGIN", "ADD", "ROLLBACK"]))
        text, number = (Answer("READ", [("a", kind, False)], [("1",)]) for kind in (25, 23))
        self.assertEqual(self.beside(["READ"], {"READ": [text]}, {"READ": [number]}), (["READ"], ["READ"]))
        # This can't run in a transaction, so it is asked once more without one.
        self.assertEqual(self.beside(["VACUUM"], {"VACUUM": [failed]}, {"VACUUM": [error("25001"), failed]}),
                         ([], ["BEGIN", "VACUUM", "ROLLBACK", "VACUUM"]))

    def test_a_new_difference(self):
        rows, other = [row(1), row(2)], [row(2, theirs="22003")]
        old, new = corpus.summed_up(rows, []), corpus.summed_up(rows, other)
        self.assertEqual((new["counts"]["real differences"], new["differences"]), (1, ["types/int4 2 5 ok 22003 SELECT 1;"]))
        for before, now, accepted, count in ((old, new, "", 1), (new, new, "", 0), (new, old, "", 0),
                                             (old, new, "types/int4 2  Why", 0)):
            with contextlib.redirect_stdout(io.StringIO()) as said:
                self.assertEqual(corpus.compare(before, now, accepted), count)
            self.assertEqual("- DIFFERS: types/int4 2 5 ok 22003 SELECT 1;" in said.getvalue(), count == 1)

    def test_an_error_that_becomes_a_wrong_answer(self):
        old, new = (corpus.summed_up([row(1)], [row(1, "fail", state)]) for state in ("22007", None))
        with contextlib.redirect_stdout(io.StringIO()) as said:
            self.assertEqual(corpus.compare(old, new, ""), 1)
        self.assertIn("- DIFFERS: types/int4 1 4 ok ok SELECT 1;", said.getvalue())

    def test_a_record_about_other_statements(self):
        old, new = corpus.summed_up([row(1)], []), corpus.summed_up([row(1)], [])
        old["corpus"]["commit"] = "another one"
        with self.assertRaisesRegex(SystemExit, "other statements"):
            corpus.compare(old, new, "")

    def downloaded(self, answers):
        """What download gives, or the exit status, if these answers come one after the other"""
        answers = [io.BytesIO(it) if isinstance(it, bytes) else it for it in answers]
        with mock.patch("time.sleep"), mock.patch("urllib.request.urlopen", side_effect=answers):
            with contextlib.redirect_stdout(io.StringIO()) as said:
                try:
                    return corpus.download()
                except SystemExit as end:
                    self.assertIn("Nothing was asked", said.getvalue())
                    return end.code

    def test_what_cannot_be_fetched(self):
        whole = gzip.compress(b"the archive")
        gone, busy, away = HTTPError("", 404, "Not Found", {}, None), HTTPError("", 503, "Busy", {}, None), URLError("no network")
        # Only what says that they are gone for good is a failure. The rest may be right again a moment later.
        for answer, status in (gone, 1), (busy, 75), (away, 75), (whole[:-9], 75), (b"<html>", 75):
            with self.subTest(answer=answer):
                self.assertEqual(self.downloaded([answer] * 4), status)
        self.assertEqual(self.downloaded([busy, whole]), b"the archive")

    def test_a_file_that_has_changed(self):
        packed = io.BytesIO()
        with tarfile.open(fileobj=packed, mode="w") as files:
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
