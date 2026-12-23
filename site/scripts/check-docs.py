#!/usr/bin/env python3
"""Do what the documentation shows, and compare what comes out with what it says.

usage: check-docs.py PROGRAM [PAGE...] [--write]

PROGRAM is the `lemmadb` to ask, such as target/release/lemmadb. A PAGE is a file of
site/src/content/docs without its ending, and without one all pages are checked. With --write
what came out replaces what a block shows, for a person to read before it is committed.
`./check` runs this too.

Each page has a new folder. In it, from top to bottom, this is checked:

  ```console run          What stands behind a prompt is typed into a terminal, and the rest has to
                          come out. `terminal=2` is another terminal beside the first. All is for
                          one program, since a reader copies it at once
  ```sql run              Statements that work
  ```rust run             A program for the library beside PROGRAM. The next ```text block is what
                          it prints
  ```antt from=PATH       The text is in this file of the repository, but for its spaces
  | Example | Result |    Each example is an expression that has this result
  | Example |             Each example is a statement that works
  | Refused |             Each of these statements is refused by its name
  | Hex |                 The bytes that the last `hexdump -C` above the table has shown
  `folder/file`           It is in the repository, and so is what a link to the repository leads to
  postgresql://…          With this address, `psql` reaches the server that the page has started

In what should come out, `…` stands for anything, and alone on a line for any lines.
"""
import argparse
import codecs
import fcntl
import multiprocessing
import os
import pty
import re
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DOCS = ROOT / "site/src/content/docs"
# The shell's prompt, or one such as `bank=> `. src/lib/docs.ts has the same.
PROMPT = re.compile(r"(\$ |\w+[=\-(']\S?[>#] )")
# The old bash of a Mac says this now and then, if the programs of a pipe begin at the same moment.
NOISE = re.compile(r"^bash: child setpgid .*\n", re.M)
FENCE = re.compile(r"^```(\w+)([^\n]*)\n(.*?)^```$", re.M | re.S)
# A path in `code`, or a link to a file or a folder of the repository
PLACE = re.compile(r"`((?!target/)(?:[\w.-]+/)+[\w.-]*|[A-Z]+\.md)`|https://github\.com/reachjalil/lemmadb/(?:blob|tree)/main/([^)#\s]+)")
ADDRESS = re.compile(r"postgresql://[^\s`\")]+")
# Seconds that an example may take. A busy machine can need more than ten.
PATIENCE = 60


class Wrong(Exception):
    """What came out isn't what the page says."""


class Skipped(Exception):
    """This machine lacks a program that the page needs."""


# ---- A terminal


class Terminal:
    """A shell that believes a person sits in front of it."""

    def __init__(self, folder, env):
        self.pid, self.file = pty.fork()
        if self.pid == 0:
            os.chdir(folder)
            os.execvpe("bash", ["bash", "--norc", "--noprofile", "--noediting", "-i"], env)
        fcntl.ioctl(self.file, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 240, 0, 0))
        self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self.screen = ""  # what came out since the last line was typed
        self.wait(None)

    def read(self, seconds):
        """Takes what comes out within this time, and says whether anything did."""
        if not select.select([self.file], [], [], seconds)[0]:
            return False
        try:
            data = os.read(self.file, 1 << 16)
        except OSError:  # Linux says it like this when the shell has ended.
            data = b""
        self.screen += self.decoder.decode(data).replace("\r", "")
        return bool(data)

    def prompt(self):
        """The prompt that waits for the next line, if one does."""
        last = self.screen[self.screen.rfind("\n") + 1:]
        return last if PROMPT.fullmatch(last) else ""

    def output(self):
        return NOISE.sub("", self.screen[:len(self.screen) - len(self.prompt())])

    def take(self):
        """Gives what came out, and forgets it."""
        text, self.screen = self.output(), self.prompt()
        return text

    def wait(self, wanted):
        """Reads up to the next prompt. If there can't be one, since the program goes on, `wanted` says what
        comes out until then."""
        end = time.monotonic() + PATIENCE
        while time.monotonic() < end:
            if self.prompt():
                if not self.read(0.02):
                    return
            elif wanted is not None and same(wanted, self.output()):
                if not self.read(0.5):
                    return
            else:
                self.read(0.1)

    def type(self, line, wanted=None):
        """Types a line and gives what comes out."""
        self.screen = ""
        # `^C` is how a terminal shows Ctrl-C.
        key = {"^C": b"\x03", "^D": b"\x04"}.get(line)
        os.write(self.file, key or line.encode() + b"\n")
        # The terminal shows what is typed, and that isn't a part of the answer.
        while self.read(0.25) and "\n" not in self.screen:
            pass
        self.screen = self.screen.removeprefix(line).removeprefix("\n")
        self.wait(wanted)
        return self.take()

    def close(self):
        os.close(self.file)
        try:
            os.killpg(self.pid, signal.SIGHUP)
        except (ProcessLookupError, PermissionError):
            pass  # It has ended by itself. A Mac says so with the second one.
        os.waitpid(self.pid, 0)


def plain(text):
    return "\n".join(line.rstrip() for line in text.split("\n")).rstrip("\n")


def same(wanted, text):
    parts = []
    for line in plain(wanted).split("\n"):
        if line == "…":
            parts.append(r"(?:.*\n)*")
        else:
            parts.append(re.escape(line).replace("…", ".*") + "\n")
    return re.fullmatch("".join(parts), plain(text) + "\n") is not None


# ---- A page


class Page:
    def __init__(self, path, program, folder):
        self.path, self.program, self.folder = path, program, Path(folder)
        self.text = path.read_text()
        self.terminals = {}
        self.port = free_port()
        self.version = subprocess.run([program, "--version"], capture_output=True, text=True).stdout.split()[-1]
        self.checked = 0
        self.dump = ""
        self.env = self.make_env()

    def make_env(self):
        """The programs as the page names them, though others may run on this machine too."""
        bin, home = self.folder / "bin", self.folder / "home"
        bin.mkdir()
        home.mkdir()
        psql = shutil.which("psql")
        wrap(bin / "lemmadb", f'case "$1 $*" in "serve "*--listen*) ;; "serve "*) set -- "$@" --listen 127.0.0.1:{self.port} ;; esac\n'
                              f'exec "{self.program}" "$@"')
        # Without its editor for lines, psql leaves the screen alone.
        wrap(bin / "psql", f'exec "{psql}" -X -n "$@"' if psql else "exit 127")
        env = {
            "PATH": f"{bin}:{os.environ['PATH']}", "HOME": str(home), "PS1": "$ ", "PS2": "> ", "TERM": "dumb",
            "PGPORT": str(self.port), "PAGER": "", "LC_ALL": "C.UTF-8", "TMPDIR": str(self.folder),
            "BASH_SILENCE_DEPRECATION_WARNING": "1",
        }
        return env

    def terminal(self, name):
        if name not in self.terminals:
            place = self.folder / "place"
            place.mkdir(exist_ok=True)
            self.terminals[name] = Terminal(place, self.env)
            # Only the programs of this page may be stopped by it.
            pids = ",".join(str(it.pid) for it in self.terminals.values())
            wrap(self.folder / "bin/pkill", f'signal=$1; shift\nexec {shutil.which("pkill")} $signal -P {pids} "$@"')
        return self.terminals[name]

    def close(self):
        for terminal in self.terminals.values():
            terminal.close()

    def here(self, text):
        """A page's text with this program's version and a port that is free."""
        return text.replace("{{version}}", self.version).replace("5432", str(self.port))

    def there(self, text):
        return text.replace(str(self.port), "5432").replace(self.version, "{{version}}")

    def check(self, write):
        parts = []
        end = 0
        output = None  # what the last ```rust block printed
        wrong = []
        for block in FENCE.finditer(self.text):
            self.tables(self.text[end:block.start()], wrong)
            parts.append(self.text[end:block.start()])
            end = block.end()
            kind, words, body = block[1], block[2].split(), block[3]
            if kind == "console" and "run" in words:
                body = self.console(body, words, wrong)
            elif kind == "sql" and "run" in words:
                for sql in re.sub(r"--.*", "", body).split(";\n"):
                    self.example(" ".join(sql.split()), wrong)
            elif kind == "rust" and "run" in words:
                output = self.rust(body)
            elif words and words[0].startswith("from="):
                self.quote(body, words[0].removeprefix("from="), wrong)
            elif kind == "text" and output is not None:
                body = self.compare("the program", body, output, wrong)
                output = None
            parts.append(f"```{kind}{block[2]}\n{body}```")
        self.tables(self.text[end:], wrong)
        parts.append(self.text[end:])
        for address in dict.fromkeys(ADDRESS.findall(self.text)):
            self.address(address, wrong)
        for place in PLACE.finditer(FENCE.sub("", self.text)):
            path = place[1] or place[2]
            self.checked += 1
            if not (ROOT / path).exists():
                wrong.append(f"  there is no {path} in the repository")
        if write and "".join(parts) != self.text:
            self.path.write_text("".join(parts))
        if wrong:
            raise Wrong("\n".join(wrong))

    def compare(self, what, wanted, text, wrong):
        self.checked += 1
        if same(self.here(wanted), text):
            return wanted
        text = self.there(plain(text)) + "\n"
        wrong.append(f"  {what}\n    the page says\n{indent(wanted)}\n    but it gives\n{indent(text)}")
        return text

    def quote(self, body, path, wrong):
        self.checked += 1
        text = " ".join((ROOT / path).read_text().split())
        for part in re.split(r"^\s*…$", body, flags=re.M):
            at = text.find(" ".join(part.split()))
            if at < 0:
                wrong.append(f"  {path}\n    doesn't have\n{indent(part)}")
            text = text[max(at, 0):]

    def address(self, address, wrong):
        self.checked += 1
        asked = ["psql", self.here(address), "-c", "SELECT 1"]
        run = subprocess.run(asked, env=self.env, capture_output=True, text=True, timeout=PATIENCE)
        if run.returncode:
            wrong.append(f"  {address}\n    is refused by psql\n{indent(run.stderr)}")

    def console(self, body, words, wrong):
        # The button to copy a block gives all that is typed in it. A shell that gets lines for `lemmadb` along with
        # the one that starts it runs them itself.
        if len({it[0] == "$ " for it in map(PROMPT.match, body.splitlines()) if it}) > 1:
            wrong.append(f"  {body.splitlines()[0]}\n    is in a block that also has lines for another program")
        name = next((word for word in words if word.startswith("terminal=")), "terminal=1")
        if why := missing(body):
            raise Skipped(why)
        terminal = self.terminal(name)
        shown = []
        # What comes before the first prompt is the rest of a line that was typed in an earlier block.
        for typed, wanted, is_last in steps(body):
            if typed is None:
                terminal.wait(self.here(wanted))
                text = terminal.take()
            else:
                prompt, line = PROMPT.match(typed) or ("", typed), PROMPT.sub("", typed, count=1)
                prompt = prompt[0] if prompt else ""
                if prompt and not terminal.prompt():
                    # What was typed last may still be at work, if nothing had to come out of it.
                    terminal.wait(None)
                    if late := terminal.take():
                        wrong.append(f"  before {typed}\n    this came out\n{indent(late)}")
                if prompt and prompt != terminal.prompt():
                    wrong.append(f"  {typed}\n    the prompt is {terminal.prompt()!r}")
                shown.append((terminal.prompt() if prompt else "") + line + "\n")
                text = terminal.type(self.here(line), self.here(wanted) if is_last else None)
            text = self.compare(typed or f"after the last line in {name}", wanted, text, wrong) if text or wanted else ""
            shown.append(text)
            if "hexdump -C" in (typed or ""):
                self.dump = "".join(re.findall(r"^[0-9a-f]{8}  ([0-9a-f ]+)", text, re.M)).replace(" ", "")
        return "".join(shown)

    def rust(self, body):
        """Compiles with the library that cargo made next to the program, and runs that."""
        folder = self.program.parent
        library = folder / "liblemmadb.rlib"
        if not library.exists():
            raise Skipped(f"there is no {library}")
        source, program = self.folder / "main.rs", self.folder / "main"
        source.write_text(body)
        # What the library needs is in `deps`, and since cargo 1.100 in a folder of its own.
        needed = [f"-Ldependency={it}" for it in (folder / "deps", *folder.glob("build/lemmadb-core/*/out"))]
        built = subprocess.run(["rustc", "--edition", "2024", "--extern", f"lemmadb={library}", *needed,
                                "-D", "warnings", "-o", program, source], stderr=subprocess.PIPE, text=True)
        if built.returncode:
            return built.stderr
        place = self.folder / "place"
        place.mkdir(exist_ok=True)
        run = subprocess.run([program], cwd=place, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=PATIENCE)
        return run.stdout

    # ---- Tables of examples

    def tables(self, text, wrong):
        head = None
        bytes = ""
        for line in text.split("\n"):
            if not line.startswith("|"):
                head = None
            elif head is None:
                head = cells(line)
            elif not re.fullmatch(r"[|: -]+", line):
                row = dict(zip(head, cells(line)))
                self.row(row, wrong)
                bytes += code(row.get("Hex", "")).replace(" ", "")
        if bytes:
            self.checked += 1
            if bytes != self.dump:
                wrong.append(f"  the table of bytes has\n      {bytes}\n    but the log has\n      {self.dump}")

    def row(self, row, wrong):
        if "Refused" in row:
            self.example(code(row["Refused"]), wrong, refused=True)
        elif "Result" in row:
            self.example(f"SELECT {code(row['Example'])}", wrong, code(row["Result"]))
        elif "Example" in row:
            self.example(code(row["Example"]), wrong)

    def example(self, sql, wrong, result=None, refused=False):
        """Runs a statement, which has to work, to have this result, or to be refused."""
        if not sql:
            return
        if "examples" not in self.terminals:
            self.terminal("examples").type("lemmadb examples")
        text = self.terminal("examples").type(sql.rstrip(";") + ";")
        self.checked += 1
        given = plain(text)
        if refused:
            if "is not supported by LemmaDB" not in text:
                wrong.append(f"  {sql}\n    the page says that this is refused by name, but it gives\n{indent(given)}")
        elif "ERROR:" in text:
            wrong.append(f"  {sql}\n    this gives\n{indent(given)}")
        elif result is not None:
            given = text.split("\n")[2].strip()
            if given != ("" if result == "NULL" else result):
                wrong.append(f"  {sql}\n    the page says {result}, but it gives {given or 'NULL'}")


def missing(body):
    """What this machine lacks for these commands"""
    for name in ("psql", "hexdump"):
        if f"{name} " in body and not shutil.which(name):
            return f"there is no {name} here"
    if "psql " in body:
        version = subprocess.run(["psql", "--version"], capture_output=True, text=True).stdout
        if int(re.search(r"\d+", version)[0]) < 18:
            return "psql is older than 18 here and warns of that"


def steps(body):
    """The lines that are typed, each with what has to come out before the next one, and which is the last."""
    typed, wanted = None, ""
    for line in body.splitlines():
        if PROMPT.match(line) or line in ("^C", "^D"):
            if typed is not None or wanted:
                yield typed, wanted, False
            typed, wanted = line, ""
        else:
            wanted += line + "\n"
    yield typed, wanted, True


def cells(line):
    parts = re.split(r"(?<!\\)\|", line.strip().strip("|"))
    return [part.strip().replace("\\|", "|") for part in parts]


def code(cell):
    """What stands between the backquotes of a cell"""
    found = re.search(r"(`+)(.+?)\1", cell)
    return found[2].strip() if found else ""


def indent(text):
    return "\n".join("      " + line for line in plain(text).split("\n"))


def wrap(path, script):
    path.write_text(f"#!/bin/sh\n{script}\n")
    path.chmod(0o755)


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def check(path, program, write):
    """Checks one page. Gives how many examples were right, why it was skipped, and what is wrong with it."""
    start = time.monotonic()
    why, wrong = "", ""
    # The system may keep its folder for temporary files behind a link, and then a program shows both names.
    with tempfile.TemporaryDirectory(prefix="lemmadb-docs.", dir=Path(tempfile.gettempdir()).resolve()) as folder:
        page = Page(path, program, folder)
        try:
            page.check(write)
        except Skipped as skipped:
            why = str(skipped)
        except Wrong as error:
            wrong = str(error)
        finally:
            page.close()
    said = f"WRONG\n{wrong}" if wrong else f"skipped, since {why}" if why else f"{page.checked} right" if page.checked else "nothing to check"
    print(f"{path.stem:14} {time.monotonic() - start:4.1f} s  {said}", flush=True)
    return 0 if wrong or why else page.checked, why, wrong


def main():
    parser = argparse.ArgumentParser(usage=__doc__.split("\n\n")[1].removeprefix("usage: "))
    parser.add_argument("program", type=Path)
    parser.add_argument("pages", nargs="*")
    parser.add_argument("--write", action="store_true")
    args = parser.parse_args()
    program = args.program.resolve()
    if not program.is_file():
        sys.exit(f"check-docs.py: there is no {program}. Build it with cargo build --release")
    paths = [DOCS / f"{name}.md" for name in args.pages] or sorted(DOCS.glob("*.md"))
    # A page waits for its terminals most of the time, so some of them go side by side.
    with multiprocessing.get_context("spawn").Pool(min(4, len(paths))) as pool:
        pages = pool.starmap(check, [(path, program, args.write) for path in paths], chunksize=1)
    if any(wrong for _, _, wrong in pages):
        sys.exit("If a block is out of date, --write puts there what came out. Read that before you commit it.")
    skipped = {why for _, why, _ in pages if why}
    print(f"{sum(right for right, _, _ in pages)} examples are right" +
          (f", and some pages were skipped, since {' and '.join(sorted(skipped))}" if skipped else ""))


if __name__ == "__main__":
    main()
