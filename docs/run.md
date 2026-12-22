# Run LemmaDB

One script does it, from the root of the repository:

```sh
./lemma demo     # a transfer, a crash halfway through another, and what is left
./lemma          # a prompt; type help
```

It compiles the engine from its Rattle source with `rustc`, with the contracts taken out and overflow checks
on, and keeps the result until a source file changes. Everything stays in memory.

## On a Mac

If you have Rust 1.85 or later, `./lemma` runs natively, on Apple silicon too. Python 3 comes with Apple's
command line tools.

If you would rather install nothing but a container runtime, start Docker Desktop, OrbStack or Colima and run:

```sh
./lemma --container demo
```

The first run downloads the official `rust:1` image and builds the engine inside it. The repository is mounted
read-only, and the build is kept in a volume named `lemmadb-build`. Without a new enough Rust, `./lemma` picks the
container by itself. To remove the build, run `docker volume rm lemmadb-build`.

## On Linux

The same two ways work.

## A first session

```text
table 2                             table 0
index 0 u 0                         done
begin rr                            begin 1
insert 1 0 i1 x416461               row 1
insert 1 0 i2 x426f                 row 2
commit 1                            done
begin rr                            begin 2
query 2 0 0 asc 10 cmp 0 4 i1       rows ,i2,x426f
```

On the left is what you type, and on the right the answer. The last line is
`SELECT * FROM t WHERE c0 > 1 ORDER BY c0 LIMIT 10`. SQL text is being built.

## Check the theorems

This needs AnTT, the proof checker in [Rattle's repository](https://github.com/anthropics/rattle), built at commit
`3237c1496bb7566637d2bacf51c67d8c984d4e56`. On a Mac, apply `engine/tools/antt-mac.patch` first: it lets the checker
name its cache there and changes no rule of the logic. Then:

```sh
ANTT=path/to/checker RATTLE=path/to/rattle engine/tools/lemmas.sh --report report.json
```

It starts from an empty cache and takes under a minute. The file should end with `"verdict": "accepted"`. That says
the theorems about the design hold. It says nothing about the code.

The Rattle compiler, which could prove the code, runs only on x86-64 Linux with AVX2. It has not accepted the
engine yet.
