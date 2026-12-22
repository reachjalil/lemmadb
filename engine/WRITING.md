# Writing a crate here

Read these first, in the pinned Rattle checkout (`.local/rattle-src`):
`skills/rattle/SKILL.md`, `skills/rattle/references/{errors,large,lemmas}.md`
and `skills/antt/SKILL.md`. For a full crate that is small, copy
`rattle/tests/programs/set/{tree,app}` there, or `lemma_mvcc` here.
Check that a library method exists, and read its contract, in
`rattle/library/{core,alloc,std}/src` before you call it.

## Layout

```
CRATE/BUILD.bazel          rattle_library(name, deps = ["@rattle//library/std", "//engine/DEP"])
CRATE/src/lib.rt           code and contracts
CRATE/specs/Lib.antt       what it means; starts with `pub mod Lemmas`, as a `mod` line comes first
CRATE/specs/Lemmas.antt    lists the lemma files with `pub mod`
CRATE/specs/Lemmas/*.antt  facts about the specs
CRATE/proofs/Invariants.antt   one record for each function with a loop, and sizes for recursion
CRATE/proofs/Lib.antt      the default tactic, with our lemmas in its ruleset
CRATE/tests/types.antt     our copy of what the compiler writes in `Rattle.CRATE.types`
CRATE/tests/host.rs        behavior tests, run by tools/host.sh
CRATE/faults.json          planted faults
```

## Code

- Functions of 5 to 40 lines, `while` and `for i in a..b` loops, indices, plain
  `match`. No iterator chains, no closures, no `?` on our own types, no macros
  but `unreachable!()` where a proof can show it.
- Every type that goes out of scope has `#[derive(Drop)]`.
- `+ - * / << >> [i] as` are proof obligations. Guard them where the bound is
  visible, or use `wrapping_`.
- Name the clauses, as in `ensures sorted { … }`.

## Mathematics

- `u8..u64, usize` are ℕ, `i64` is ℤ from `RattleIntegers.Integer`, `bool` is
  `Bool`, `Vec<T>` and `&[T]` are `List`, a tuple is flat, `Box<T>` is `T`.
- Enums and structs come from `Rattle.CRATE.types`: a variant is a constructor
  and a struct is a record. `tests/types.antt` mirrors them.
- Lemma files import from `native.*`, `std.*`, `RattleGenerated.Prelude`,
  `RattleIntegers.Integer` and our own `Rattle.CRATE.specs`. The lemma checker
  has no `Rattle.core`.
- Check with `tools/lemmas.sh CRATE`. No hole, axiom or `unproved` may remain
  in `specs/`. If a fact does not close, delete the claim and say so in your
  report. Do not weaken the name of the lemma to hide it.

## Proof files

The native Mac checks do not produce compiler goal names. In
`proofs/Lib.antt`, set the default tactic and do not write answers for guessed
names, because one wrong name stops the crate. In `Invariants.antt`, loop names
follow the rules in the skill: `loop-VAR`, or the bare label. Label loops to make the names sure.
List each goal that you expect to stay open in a comment, with the lemma that
answers it.

## Faults

`faults.json` is a list of `{"name", "file", "old", "new", "breaks"}`. `old`
occurs once in the file. `breaks` is the contract that must refuse it. Every
fault must also fail a host test, which `tools/faults.py` checks.

## Checking on a Mac

`.local/bin/checker` is the pinned AnTT checker, built for this machine: apply
`tools/antt-mac.patch` in a checkout of the pinned Rattle repository, and run
`cargo build --release -p antt` in its `antt/` folder. The patch changes how the
checker names its cache, since a Mac has no `/proc`, and no rule of the logic.
`ANTT` and `RATTLE` name another checker and checkout.

`tools/lemmas.sh CRATE` checks a small crate in about a second. Use
`tools/lemmas.sh --goals CRATE` to see a named hole's goal. To avoid a slow
import, take ℕ and lists from `Prim.Native.Nat`, `native.List`, `native.Bool`
and `std.*`, and import `RattleGenerated.Prelude` only for a name that has no
other home. A program uses the native ℕ, never `std.Nat`.

After changing code or a contract, run `tools/host.sh CRATE`, then
`tools/agree.py` for `lemma_core` or `tools/agree.py --parts` for the crates below
it. It runs the code as Rust and has AnTT compute the same calls from `specs/`,
so a contract that says something else than the code shows up here. It checks
examples only.
