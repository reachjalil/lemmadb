# LemmaDB, for whoever changes it

LemmaDB is a very small PostgreSQL-compatible database, and a research preview. It speaks PostgreSQL's protocol and a
part of its SQL, which [README.md](README.md) lists.
Its engine is written in Rattle, which is Rust with contracts that a proof checker reads, and theorems about the
engine's design have been checked by machine. Around the engine is ordinary Rust for SQL, the log on disk and the
protocol, with no dependencies at all.

This page is for people and for coding agents. Machines judge a change in the same way, whoever wrote it.

## Where things are

| Folder | What it holds |
|---|---|
| `engine/` | The engine in Rattle: `src/*.rt`, what the contracts mean in `specs/`, tests and planted bugs |
| `crates/lemmadb-core/` | The same code as plain Rust. **Generated: never edit it** |
| `crates/lemmadb/` | The database: SQL, sessions, the calls that change the files, the protocol and the program |
| `crates/lemmadb-web/`, `crates/lemmadb-play/` | The engine, and the whole database, in a web page |
| `site/`, `docs/` | lemmadb.com, and how to run everything |
| `tests/`, `benchmarks/` | Comparison with PostgreSQL 18: the answers, and the speed |
| `proofs/` | Every claim, its exact condition, and the results that it rests on |
| `skills/` | How to make the usual changes, step by step |

| To change | Start in |
|---|---|
| What a statement can say | `crates/lemmadb/src/sql/parse.rs`, `ast.rs` and `print.rs` |
| What a statement does, or a function | `crates/lemmadb/src/sql/`, where `mod.rs` says what each file is for |
| A type | `crates/lemmadb/src/sql/types.rs` |
| Who waits for whom | `crates/lemmadb/src/tables.rs` |
| How sessions take turns, and when a commit is durable | `crates/lemmadb/src/store.rs` |
| What goes to the files of a database, and in which order | `engine/lemma_file/src/lib.rt`, and `crates/lemmadb/src/log.rs` for the calls |
| What `psql` and drivers see | `crates/lemmadb/src/wire.rs` |
| The program: its words, such as `serve` and `inspect`, and its shell | `crates/lemmadb/src/main.rs` and `shell.rs` |
| Which database a client gets | `crates/lemmadb/src/databases.rs` |
| Visibility, locks, indexes, recovery, query plans | `engine/`, and first [engine/DESIGN.md](engine/DESIGN.md) |

## How to work

1. Read what you will change and whoever calls it. The skills below know the way through the longer files.
2. Write the test first, and see it fail. Beside `cargo test`,
   `python3 tests/compare.py NAME --program target/debug/lemmadb` compares the script NAME of `tests/sql` with
   PostgreSQL's answers, in a second. Without `--program` it first builds the program as it is released.
3. Make the change, as small as it can be.
4. Run the checks:

```sh
./check             # always: formatting, lints, tests, generated code, documents. About a minute
./check postgres    # after a change to what SQL does. Needs PostgreSQL 18
./check engine      # after a change in engine/: its own tests, and some planted bugs
./check bugs CRATE  # every planted bug of that crate
./check proofs      # every theorem. The first run builds the proof checker
```

| If this fails | Then |
|---|---|
| formatting | Run `cargo fmt --all`. |
| lints | Fix what it says. Don't silence it with `allow`. |
| generated Rust | Make the change in `engine/`, then run `python3 engine/tools/generate.py`. |
| documents, documentation | A page names something that is gone, or shows what no longer comes out. Correct the page. |
| claims | A claim rests on something that is gone, or its page is old. `python3 proofs/table.py` writes the page. |
| the power cut, on GitHub | A confirmed commit could be lost, since something isn't flushed, or too late. `tests/power.py` names the step of the program after which that is so, and `tests/power_databases.py` does it for whole databases and their names. Both need Linux and `strace`. |
| power-blocks, on GitHub and only by hand | The same as `tests/power.py`, but under ext4, XFS or Btrfs, on a disk that notes each write and each flush. The end of the log says for some of the wrong disks what LemmaDB found there and what there should have been. `tests/power_blocks.py` says how it goes. |
| jepsen, on GitHub and only by hand | Clients got answers that their isolation level rules out. The log names the transactions. `tests/jepsen/README.md` says what has to hold. |
| corpus, on GitHub | A statement that passed no longer does, or one that LemmaDB doesn't refuse gets another answer from PostgreSQL 18. `python3 tests/corpus.py float8` shows each miss of one file with both answers. If the change is right, say why in `tests/corpus.lost`. |
| PostgreSQL's answers | PostgreSQL is right. If LemmaDB differs on purpose, say so in `tests/differences.sql`. |
| a planted bug survives | No test notices that mistake. Write the test, and keep the bug. |
| a theorem is refused | Read its goal with `engine/tools/lemmas.sh --goals CRATE`. The design may really be wrong. |

The results in `proofs/results/` are about certain sources, and `./check` counts those that are about older ones.
`python3 proofs/record.py` renews them, which takes twenty minutes and isn't needed for each change. The workflow `record`
does it on GitHub, also for `corpus`, whose number the README has, and for `power-blocks`, which needs root.

A check that fails is telling you something. Never make it pass by weakening a test, a contract or a theorem,
or by taking out a planted bug. If one of these is wrong itself, change it and say why in the commit.

## Rules

- `engine/` is the source and `crates/lemmadb-core` is generated from it. Commit both together.
- A function in the engine that you change keeps its contract or gets a stronger one. A new public one also gets a call in
  `engine/lemma_restart`, since the compiler's verdict on that program covers only what the program reaches. `./check engine`
  names each function without one.
- A new behavior comes with a test that fails without it. In the engine it also comes with a planted bug,
  which is an entry in the crate's `faults.json` that a test has to catch.
- No dependencies, only Rust's `std`. No `unsafe`.
- Bytes on disk outlive the program. What an earlier release wrote opens as before. What it can't read, it has to refuse,
  so what is new in the log begins with a kind of entry or a word that it doesn't know. `tests/upgrade.py` asks its
  program. Never change the logs in `crates/lemmadb/tests/logs`.
- Errors have PostgreSQL's SQLSTATE and its exact message. Ask a real PostgreSQL and don't recall it.
- What is hard to do right is refused with `Error::unsupported`. An answer that is nearly right is worse.
- Most functions have 5 to 40 lines, and all have plain names. A comment says why, in one sentence, for a stranger.
- A commit does one thing, and its message says what changed and why. Rebase before you push, and never rewrite
  `main`.
- Everything here is public, commit messages too: no secrets, no paths of your machine, no names of customers.

## What may be claimed

Never claim more than was checked. These are the words of [proofs/README.md](proofs/README.md):

- **proved-code**: The Rattle compiler accepted the function against its contract, with no goal left open. This is about
  the source in `engine/`, in the run that `proofs/results/rattle.json` records.
- **proved-design**: Rattle's proof checker, AnTT, accepted a theorem about the definitions that the contracts
  name. It says something about the design, and not that the code follows it.
- **tested**: Compared with PostgreSQL, random tests, planted bugs or crash tests.
- **trusted**: Taken as given: Rattle and its checker, rustc and Rust's library, the Rust around the engine, the operating system,
  the processor and the disk.
- **missing**: Not supported yet.

So don't write that the database is proved. The source of the engine is, against its contracts. A text that speaks of this
says what it leaves out, too:

- The SQL, the sessions, the protocol and the calls that change the files are tested, and the disk is trusted. Which calls that
  takes is decided in the engine.
- What people run is made from the same source, without its contracts, by a script and by Rust's compiler. That is tested.
- The whole program that has a verdict is `engine/lemma_restart`, a demonstration in memory. It isn't the one that people run.
- Rattle, its checker and the checker's two kernels are a young research preview, and their authors say that they have known holes.
  The second kernel reads every theorem again, and the compiler's proofs about the whole program. That this kernel is verified
  is what its authors say, in a proof that isn't public.

**A change in `engine/` makes the compiler's record old**, a comment too. The code is then tested and not proved, and
`./check` says so for each claim, until the compiler has accepted it again. GitHub's machine asks it about each pull request
that changes the engine, in the workflow `rattle`, and keeps the new record there as a file `rattle.json` for `proofs/results/`.
Never change a label or a claim to get around that.

A new claim goes into `proofs/claims.json`, with its condition and what it rests on. Numbers come from `proofs/results/`,
or from a measurement that the text names.

## Skills

| To do this | Read |
|---|---|
| Add an SQL function | [skills/add-a-function](skills/add-a-function/SKILL.md) |
| Add a type | [skills/add-a-type](skills/add-a-type/SKILL.md) |
| Add a statement | [skills/add-a-statement](skills/add-a-statement/SKILL.md) |
| Change the engine | [skills/change-the-engine](skills/change-the-engine/SKILL.md) |
| State a theorem and check it | [skills/state-a-theorem](skills/state-a-theorem/SKILL.md) |
| Find a difference from PostgreSQL | [skills/find-a-difference](skills/find-a-difference/SKILL.md) |

[PROMPTS.md](PROMPTS.md) has ten pieces of work that are ready to begin, and [ROADMAP.md](ROADMAP.md) says
what isn't planned.
