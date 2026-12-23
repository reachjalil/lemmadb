"""Runs some tests many times on a busy machine, with the right program and with wrong ones: often.py TIMES AT-ONCE TEST... -- NAME...
The right one has to pass each time, and each wrong one has to fail each time."""
import collections, concurrent.futures as cf, json, os, pathlib, re, shutil, subprocess, sys
words = sys.argv[1:]
cut = words.index("--")
times, at_once, tests, names = int(words[0]), int(words[1]), words[2:cut], words[cut + 1:]
known = {name: rest for name, *rest in eval(pathlib.Path(__file__).with_name("mutants.list").read_text())}

def build(name):
    """The program with the tests of the library in it"""
    file, old, new = known.get(name, ("README.md", "", ""))
    path = pathlib.Path(file)
    text = path.read_text()
    try:
        path.write_text(text.replace(old, new, 1) if old else text)
        done = subprocess.run(["cargo", "test", "-q", "-p", "lemmadb", "--lib", "--no-run", "--message-format=json"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, check=True)
    finally:
        path.write_text(text)
    made = [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]
    program = next(it["executable"] for it in made if it.get("executable") and it["target"]["name"] == "lemmadb")
    return shutil.copy(program, f"wrong/{re.sub('[^a-z]+', '-', name)}")

def run(program):
    done = subprocess.run([program, "--exact", *tests], capture_output=True, text=True, timeout=300)
    assert f"running {len(tests)} test" in done.stdout, done.stdout
    return ", ".join(sorted(re.findall(r"^    (\S+)$", done.stdout, re.M))) if done.returncode else "all passed"

bad = 0
for name in ["the right program", *names]:
    program = os.path.abspath(build(name))
    with cf.ThreadPoolExecutor(at_once) as pool:
        found = collections.Counter(pool.map(run, [program] * times))
    is_right = name not in known
    bad += found["all passed"] != (times if is_right else 0)
    print(f"{name} ({times} times, load {os.getloadavg()[0]:.0f} on {os.cpu_count()} cores)")
    for what, count in found.most_common():
        print(f"    {count:4}  {what}", flush=True)
sys.exit(bad > 0)
