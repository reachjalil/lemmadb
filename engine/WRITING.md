# Writing a crate of the engine

Read these first, in a checkout of the pinned [Rattle](https://github.com/anthropics/rattle)
repository: `skills/rattle/SKILL.md`, `skills/rattle/references/{errors,large,lemmas}.md` and
`skills/antt/SKILL.md`. For a full crate that is small, look at `lemma_mvcc` here, or at
`rattle/tests/programs/set/{tree,app}` there. Before you call a library function, see that it
exists and read its contract, in `rattle/library/{core,alloc,std}/src`.

[DESIGN.md](DESIGN.md) has the rules for every crate. This is how to follow them.

## Layout

```
CRATE/BUILD.bazel          rattle_library(name, deps = ["@rattle//library/std", "//engine/DEP"])
CRATE/src/lib.rt           code and contracts
CRATE/specs/Lib.antt       what it means. It starts with `pub mod Lemmas`, as a `mod` line comes first
CRATE/specs/Lemmas.antt    lists the lemma files with `pub mod`
CRATE/specs/Lemmas/*.antt  facts about the specs
CRATE/proofs/Invariants.antt   one record for each function with a loop, and sizes for recursion
CRATE/proofs/Lib.antt      the default tactic, with our lemmas in its ruleset
CRATE/tests/types.antt     our copy of what the compiler writes in `Rattle.CRATE.types`
CRATE/tests/host.rs        tests of the code, run by engine/tools/host.sh
CRATE/faults.json          bugs to plant
```

## Code

- Functions of 5 to 40 lines, `while` and `for i in a..b` loops, indices, plain `match`. No
  iterator chains, no closures, no `?` on our own types, no macros but `unreachable!()` where a
  proof can show it.
- Every type that goes out of scope has `#[derive(Drop)]`.
- `+ - * / << >> [i] as` each have to be proved safe. Guard them where the bound is visible, or
  use `wrapping_`.
- Name the clauses of a contract, as in `ensures sorted { … }`.
- After a change, `python3 engine/tools/generate.py` writes `crates/lemmadb-core` again. Never
  edit that by hand.

## Mathematics

- `u8..u64, usize` are ℕ, `i64` is ℤ from `RattleIntegers.Integer`, `bool` is `Bool`, `Vec<T>` and
  `&[T]` are `List`, a tuple is flat, `Box<T>` is `T`.
- Enums and structs come from `Rattle.CRATE.types`: a variant is a constructor and a struct is a
  record. `tests/types.antt` mirrors them.
- Lemma files import from `native.*`, `std.*`, `RattleGenerated.Prelude`, `RattleIntegers.Integer`
  and our own `Rattle.CRATE.specs`. The checker alone has no `Rattle.core`.
- No hole, axiom or `unproved` may stay in `specs/`. If a fact doesn't close, delete the claim and
  say so. Don't keep the name of a lemma over a weaker statement.
- A theorem that the project quotes is in `proofs/claims.json`, with a plain sentence that says no
  more than its statement does. If you change the statement, read that sentence again.

## Proof files

Only the Rattle compiler reads `CRATE/proofs/`, and it alone knows the names of its goals. In
`Lib.antt`, set the default tactic, and don't write answers for names that you guess, because one
wrong name stops the crate. In `Invariants.antt`, loop names follow the rules in the skill:
`loop-VAR`, or the bare label. Label a loop to be sure of its name. List each goal that you expect
to stay open in a comment, with the lemma that answers it.

## Planted bugs

`faults.json` is a list of `{"name", "file", "old", "new", "breaks"}`. `old` occurs once in the
file, and `breaks` is the contract that has to refuse the change. Every one must also fail a test
in `host.rs`, which `engine/tools/faults.py` looks at.

## Checking

The scripts look for the proof checker at `.local/bin/checker` and for Rattle's source at
`.local/rattle-src`, at the top of this repository. `ANTT` and `RATTLE` name others. On Linux,
build the checker with `cargo build --release -p antt` in Rattle's `antt/` folder. On a Mac, apply
`engine/tools/antt-mac.patch` to the checkout first: it changes how the checker names its cache,
since a Mac has no `/proc`, and no rule of the logic.

| After a change of | Run |
|---|---|
| `specs/` | `engine/tools/lemmas.sh CRATE`, and with `--goals` to see what a named hole asks for |
| `src/` | `engine/tools/host.sh CRATE` and `engine/tools/faults.py CRATE` |
| either | `engine/tools/agree.py` for `lemma_core`, and `engine/tools/agree.py --parts` for the others |
| anything | `proofs/record.py`, which runs all of it from nothing and keeps the results |

`lemmas.sh` takes about a second for a small crate, because the checker keeps what it accepted in
a cache and trusts that the next time. `lemmas.sh --report FILE` starts with an empty cache, and
only such a run counts as a result.

To avoid a slow import, take ℕ and lists from `Prim.Native.Nat`, `native.List`, `native.Bool` and
`std.*`, and import `RattleGenerated.Prelude` only for a name that has no other home. A program uses
the native ℕ, never `std.Nat`.
