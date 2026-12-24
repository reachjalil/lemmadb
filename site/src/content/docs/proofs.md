---
title: Check the proofs yourself
description: Get the proof checker, run it on every theorem, read one of them, and break one on purpose to see it refuse.
part: Understand it
order: 8
---

You don't have to believe what we say about the proofs. They are files in the repository, and the program that checks them runs on your machine.

## What a proof checker does

A compiler reads a program and refuses it if the types don't fit. A proof checker reads a theorem and its proof, and refuses them if a single step doesn't follow from the ones before. What it accepts holds for every input, and not only for those that somebody tried.

It can't tell you whether the theorem says what you want. That part is for a person to read, and further down there is one to read.

The checker is AnTT. It belongs to [Rattle](https://github.com/anthropics/rattle), the language of the engine.

## Get the checker and run it

You need `git`, Rust from [rustup](https://rustup.rs), a C compiler, and Python 3.10 or later. In the folder of the source, one command does the rest:

```console
$ ./check proofs
```

The first time, it fetches Rattle and builds the checker from its source, which {{building the checker}}. Then the checker reads each definition and each theorem from nothing, {{definitions and theorems}} of them. In [our last record](/proofs#check-theorems), that part took {{proof seconds}} seconds. Two more steps make a few hundred calls of the code, and compare what it does with what the contracts say. If nothing is wrong, the last line is `Passed: all 3.`

To check one part of the engine again while you work on it, name the part:

```console
$ engine/tools/lemmas.sh lemma_wal
```

## Read a theorem

This one is in [`engine/lemma_core/specs/Lemmas/Recovery.antt`](https://github.com/reachjalil/lemmadb/blob/main/engine/lemma_core/specs/Lemmas/Recovery.antt). It says that a restart loses nothing.

```antt from=engine/lemma_core/specs/Lemmas/Recovery.antt
mod _ (db : Db) (reach : Reach db) where
  …
  pub durable :
    committed (recover db.log).0
      ≡ committed db
```

From left to right:

- `db : Db` is a database, any one at all.
- `reach : Reach db` says that it can come up. `Reach` is a list of the ways: start empty, begin, hold one snapshot for several reads, insert, update, delete, lock a row, set a mark and go back to it, commit, roll back, make a table or an index, drop a table's last index, clean up, put a log that gives the same rows and indexes in the place of the old one, and recover from any bytes whatever. A database that came about in these ways, in any order and number, is one that the theorem speaks of.
- `recover db.log` reads the log of that database, and nothing else of it. It gives a pair, and `.0` is the first part, the new database.
- `committed` is what a new transaction would see in each table.
- `≡` says that both sides are the same.

So: take any database that can come up, throw everything away but its log, and recover from that. A new transaction sees the same rows as before.

What the names mean is written down too. `Reach` and `committed` are in [`engine/lemma_core/specs/Sound.antt`](https://github.com/reachjalil/lemmadb/blob/main/engine/lemma_core/specs/Sound.antt), and `recover` is in `Engine.antt` beside it. If a definition were wrong, the theorem would be about something else. That is why the definitions are the part to read most slowly.

## Break one on purpose

A judge that always says yes is worth nothing, so make it say no. In `engine/lemma_mvcc/specs/Lib.antt` stands the line that decides whether a snapshot sees what the transaction `xid` wrote:

```antt from=engine/lemma_mvcc/specs/Lib.antt
seen status snap xid =
    not (eqb xid 0) && (eqb xid snap.own || (ended snap xid && eqb (state status xid) 1))
```

There has to be such a transaction, so its number isn't 0. And either it is the snapshot's own, or it had ended when the snapshot was taken and its state is 1. State 1 means that it committed, and state 2 that it was rolled back.

Take `&& eqb (state status xid) 1` out. Now the line only asks whether the transaction has ended, so a payment that was rolled back would count too. Ask the checker again:

```console
$ engine/tools/lemmas.sh lemma_mvcc
ok      lemma_mvcc/specs.antt
…
REFUSED lemma_mvcc/specs/Lemmas/Seeing.antt
…
lemma_mvcc/specs/Lemmas/Seeing.antt:92:5: DependsOnUnadmitted: 1 declaration that depends on `never_changes`, which was rejected, was not checked: sees_nothing_else
…
REFUSED lemma_mvcc/specs/Lemmas/Vacuum.antt
…
lemma_mvcc/specs/Lemmas/Vacuum.antt:72:82: NoProofFound: in `dead`: change the statement, or bring in a hypothesis that rules out the values shown
  `grind`: the goal does not follow. The hypotheses hold, and the goal fails, where it asks for `seen after snap xmin ≡ false`, at `seen after snap xmin` = `true`, `snap.own` = `5`, `snap.running` = `[]`, `xmin` = `2`, …
```

The first `ok` is right. A definition can say anything, and the changed one is still a definition. What no longer follows are the theorems about it. `sees_nothing_else` said that a snapshot sees nothing that wasn't committed, besides its own changes. `dead` said that the cleanup only takes rows that nobody can see, and here the checker even names numbers for which that is false now.

`git checkout engine` puts the line back.

## What a pass means

- **It means** that the theorems follow from the definitions, for inputs of any size. The checker's report counts axioms, which are claims without a proof, and holes. Both counts have to be 0.
- **It doesn't mean** that the code follows the definitions. That is a question for the Rattle compiler. {{proved code}} The last two steps from above ask the same of the program that `cargo` builds, on some calls only: they turn random calls into questions for the checker and compare the answers.
- **You still trust** the checker. It is a research preview too. Its authors say that it has known holes, that there may be more, and that they have tested it well on x86-64 Linux only. For a Mac, our script changes how it names its cache, and none of its rules. On Linux a second program reads every finished proof again, AnTT's other kernel. Its authors say that they have verified that one, in a proof that they haven't published.

## Check the code too

The Rattle compiler reads the code of the engine with its contracts, and refuses it if a single one can't be proved. GitHub's machine asks it after each change to the engine. [Each run](https://github.com/reachjalil/lemmadb/actions/workflows/rattle.yml) has a summary, and all that the compiler printed as a file. You can ask it yourself on x86-64 Linux with AVX2 and 16 GB of memory, with `bazel` from [Bazelisk](https://bazel.build/install/bazelisk):

```sh
engine/tools/setup-compiler.sh
RATTLE=.local/rattle python3 proofs/record.py rattle
```

This takes a quarter of an hour on four cores, and nearly all of that goes into Rattle's own logic, once. The engine takes two to four minutes. Rattle's authors publish no compiler to download, so the script gets [our build](https://github.com/reachjalil/lemmadb/releases/tag/rattle-3237c149) of their source. You can [build your own](https://github.com/reachjalil/lemmadb/blob/main/docs/run.md#check-the-code) and use that. [`rattle.json`](https://github.com/reachjalil/lemmadb/blob/main/proofs/results/rattle.json) has the last record, with the compiler's checksum and our script's summary.

The compiler also gives its verdict on [a whole program with the engine in it](https://github.com/reachjalil/lemmadb/blob/main/engine/DESIGN.md#one-whole-program). This one takes any bytes for a list of calls, starts again from the log whenever the list says so, and compares what the old and the new database show. It is proved that its exit status is 0 when it ends, whatever it reads, unless memory or stack runs out. So nothing was different. You can [run it on random bytes](https://github.com/reachjalil/lemmadb/blob/main/docs/run.md#check-the-code) and look for a counterexample.

The compiler's proofs are checked by AnTT, too, and its second kernel [reads them all again](https://github.com/reachjalil/lemmadb/blob/main/docs/run.md#check-the-code): 1.4 million definitions and steps, from Rattle's own logic up to that verdict.

What the compiler says is about the source of the engine. Two things stay open:

- **SQL and the network** are plain Rust around the engine, with tests and no proofs. So are the calls that change the files. The engine says which calls to make, and in which order.
- **The program that you run** is built from the same source by Rust's compiler, after a script has taken out the contracts.

[What is proved](/proofs) has all claims, and says for each one by which theorem, on what condition, and what it leaves out.
