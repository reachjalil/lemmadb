"""Deliberately wrong versions of each rule, and whether a test notices. mutants.py REPO [NAME...]
Each has its own copy of the sources, and all share one target folder per worker. PART=0/11 takes every eleventh."""
import concurrent.futures as cf, os, pathlib, re, signal, subprocess, sys

repo = pathlib.Path(sys.argv[1]).resolve()
only = sys.argv[2:]
MUTANTS = eval(pathlib.Path(__file__).with_name("mutants.list").read_text())
work = pathlib.Path(__file__).with_name("mutants")
WORKERS, FIRST = int(os.environ.get("WORKERS", 3)), int(os.environ.get("FIRST", 0))
PART, PARTS = map(int, os.environ.get("PART", "0/1").split("/"))
# How long the tests of one may take, without its build. They need about half a minute if nothing hangs.
HANGS = int(os.environ.get("HANGS", 240))
TESTS = ["cargo", "test", "-q", "-p", "lemmadb", "--lib", "--test", "waiting", "--test", "sql", "--test", "wire", "--test", "crash"]
running = set()


def stop(program):
    """Ends a program and all that it has started, since a test that hangs outlives the cargo that began it."""
    try:
        os.killpg(program.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def stop_all(*_):
    for program in list(running):
        stop(program)
    os._exit(1)


def run(command, home, seconds):
    """The exit code and what it said, or None if it took too long"""
    program = subprocess.Popen(command, cwd=home, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
    running.add(program)
    try:
        said, _ = program.communicate(timeout=seconds)
        return program.returncode, said
    except subprocess.TimeoutExpired:
        return None
    finally:
        stop(program)
        program.wait()
        running.discard(program)


def copy(n):
    home = work / str(n)
    home.mkdir(parents=True, exist_ok=True)
    left_out = [word for name in ("target", ".git", "node_modules", "wrong") for word in ("--exclude", name)]
    subprocess.run(["rsync", "-a", "--delete", *left_out, f"{repo}/", f"{home}/"], check=True)
    return home


def one(home, name, file, old, new):
    path = home / file
    text = path.read_text()
    assert text.count(old) == 1, (name, text.count(old))
    path.write_text(text.replace(old, new))
    try:
        built = run([*TESTS, "--no-run"], home, 1800)
        if built is None or built[0]:
            return "does not build" + (" in time" if built is None else "")
        tested = run([*TESTS, "--no-fail-fast"], home, HANGS)
        if tested is None:
            return f"caught: it hangs for {HANGS} s, with a load of {os.getloadavg()[0]:.0f} on {os.cpu_count()} cores"
        failed = sorted(set(re.findall(r"^    (\S+)$", tested[1], re.M)))
        return "caught by " + ", ".join(failed[:4]) if tested[0] else "SURVIVES"
    finally:
        path.write_text(text)


def lane(n, todo):
    home, missed = copy(n), 0
    for name, *rest in todo:
        what = one(home, name, *rest)
        missed += not what.startswith("caught")
        print(f"{name:28} {what}", flush=True)
    return missed


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, stop_all)
    signal.signal(signal.SIGINT, stop_all)
    todo = [m for m in MUTANTS if not only or m[0] in only][PART::PARTS]
    with cf.ThreadPoolExecutor(WORKERS) as pool:
        missed = sum(pool.map(lane, range(FIRST, FIRST + WORKERS), [todo[n::WORKERS] for n in range(WORKERS)]))
    print(f"{len(todo)} wrong versions, {missed} not caught")
    sys.exit(missed > 0)
