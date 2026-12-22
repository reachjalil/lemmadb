"""Throwaway servers for the tests and the benchmarks: PostgreSQL 18 and LemmaDB.

Each has a temporary folder and a port of its own, listens on this machine only, and is gone at the end.
"""
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from client import Client, Lost

ROOT = Path(__file__).resolve().parent.parent
# Without a locale, PostgreSQL refuses to start on a Mac.
ENVIRONMENT = {**os.environ, "LC_ALL": "C", "PGCLIENTENCODING": "UTF8"}
FOLDERS = ["/usr/lib/postgresql/18/bin", "/opt/homebrew/opt/postgresql@18/bin", "/usr/local/opt/postgresql@18/bin"]

# A server is stopped as this program ends, so a polite request to end has to end it in the ordinary way.
signal.signal(signal.SIGTERM, lambda *_: sys.exit("stopped"))


def postgres_program(name, folder=None):
    """One of PostgreSQL 18's programs. PG_BIN or --bin names their folder if they are somewhere unusual."""
    given = folder or os.environ.get("PG_BIN")
    found = [Path(place) / name for place in ([given] if given else FOLDERS) if (Path(place) / name).exists()]
    if not found and not given and shutil.which(name):
        found = [Path(shutil.which(name))]
    if not found:
        sys.exit(f"{name} of PostgreSQL 18 isn't here. Install it, or name its folder with --bin or PG_BIN.")
    version = subprocess.check_output([found[0], "--version"], text=True).strip()
    if version.split()[2].split(".")[0] != "18":
        sys.exit(f"{found[0]} is {version.split()[2]}, and the answers here are those of PostgreSQL 18.")
    return found[0]


def lemmadb_program(given=None):
    """The program under test. Without a path it is built first."""
    if given:
        return Path(given).resolve()
    subprocess.run(["cargo", "build", "--release", "--quiet", "--package", "lemmadb"], cwd=ROOT, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    return target / "release/lemmadb"


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Server:
    """What both have in common: a folder, a port, and an end that comes in any case."""

    def __enter__(self):
        self.home = Path(tempfile.mkdtemp(prefix="lemmadb-"))
        self.port = free_port()
        try:
            self.create()
            self.start()
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_):
        try:
            self.stop()
        finally:
            shutil.rmtree(self.home, ignore_errors=True)

    def connect(self, **more):
        return Client(self.port, **more)

    def wait(self, seconds=20):
        """Returns once the server answers a query."""
        until = time.monotonic() + seconds
        while True:
            try:
                client = self.connect()
                client.rows("SELECT 1")
                client.close()
                return
            except (OSError, Lost) as error:
                if time.monotonic() > until or not self.alive():
                    sys.exit(f"{self.name} doesn't answer: {error}\n{self.last_words()}")
                time.sleep(0.005)

    def last_words(self):
        log = self.home / "output"
        return log.read_text(errors="replace")[-2000:] if log.exists() else ""


class Postgres(Server):
    name = "PostgreSQL"

    def __init__(self, folder=None, **settings):
        self.folder = postgres_program("postgres", folder).parent
        quick = {"fsync": "off", "autovacuum": "off", "shared_buffers": "16MB", "max_connections": 20, "jit": "off"}
        self.settings = {**(settings or quick), "timezone": "UTC", "log_timezone": "UTC"}
        self.running = False

    def create(self):
        words = [self.folder / "initdb", "-D", self.home / "data", "-U", "postgres", "-A", "trust", "--no-sync",
                 "--locale=C", "--encoding=UTF8"]
        done = subprocess.run(words, capture_output=True, text=True, env=ENVIRONMENT)
        if done.returncode:
            sys.exit(f"initdb failed:\n{done.stderr}")

    def control(self, *words):
        words = [self.folder / "pg_ctl", "-D", self.home / "data", "-w", "-l", self.home / "output", *words]
        return subprocess.run(words, stdout=subprocess.DEVNULL, env=ENVIRONMENT).returncode == 0

    def start(self):
        settings = {**self.settings, "listen_addresses": "127.0.0.1", "port": self.port, "unix_socket_directories": ""}
        options = " ".join(f"-c {name}='{value}'" for name, value in settings.items())
        self.running = True
        if not self.control("-o", options, "start"):
            sys.exit(f"PostgreSQL didn't start:\n{self.last_words()}")

    def alive(self):
        return True

    def stop(self, how="fast"):
        if self.running:
            self.control("-m", how, "stop")
            self.running = False


class LemmaDB(Server):
    name = "LemmaDB"

    def __init__(self, program):
        self.program = program
        self.process = None

    def create(self):
        pass

    def start(self):
        words = [self.program, "serve", self.home / "data", "--port", str(self.port)]
        with open(self.home / "output", "ab") as output:
            self.process = subprocess.Popen(words, stdin=subprocess.DEVNULL, stdout=output, stderr=output)
        self.wait()

    def alive(self):
        return self.process.poll() is None

    def restart(self, empty=False):
        self.stop()
        if empty:
            shutil.rmtree(self.home / "data", ignore_errors=True)
        self.start()

    def stop(self):
        """Kills the program, which is all that a database with a log should need."""
        if self.process:
            self.process.kill()
            self.process.wait()
            self.process = None
