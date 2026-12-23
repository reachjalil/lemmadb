# Writing a crate of the engine

Read these first, in the pinned [Rattle](https://github.com/anthropics/rattle) repository, which
`engine/tools/setup-checker.sh` puts into `.local/rattle-src`: `skills/rattle/SKILL.md`,
`skills/rattle/references/{errors,large,lemmas}.md` and `skills/antt/SKILL.md`. For a full crate
that is small, look at `lemma_mvcc` here, or at `rattle/tests/programs/set/{tree,app}` there. Before
you call a library function, see that it exists and read its contract, in
`rattle/library/{core,alloc,std}/src`.

[DESIGN.md](DESIGN.md) has the rules for every crate. This is how to follow them.

## Layout

```
CRATE/BUILD.bazel          rattle_library(name, deps = ["@rattle//library/std", "//engine/DEP"])
CRATE/src/lib.rt           code and contracts
CRATE/specs/Lib.antt       what it means. It starts with `pub mod Lemmas`, as a `mod` line comes first
CRATE/specs/Lemmas.antt    lists the lemma files with `pub mod`
CRATE/specs/Lemmas/*.antt  facts about the specs
CRATE/proofs/Invariants.antt   one record for each function with a loop, and sizes for recursion
CRATE/proofs/Lib.antt      the default tactic, with our lemmas in its ruleset, and written answers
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
  and our own `Rattle.CRATE.specs`. The checker alone has no `Rattle.core`, so copy a small lemma
  from there. Only `proofs/` may import it.
- No hole, axiom or `unproved` may stay in `specs/`. If a fact doesn't close, delete the claim and
  say so. Don't keep the name of a lemma over a weaker statement.
- A theorem that the project quotes is in `proofs/claims.json`, with a plain sentence that says no
  more than its statement does. If you change the statement, read that sentence again.

## Proof files

Only the Rattle compiler reads `CRATE/proofs/`, and it alone knows the names of its goals.
`Lib.antt` sets the default tactic, and has an answer for each goal that the tactic leaves open. A
name that isn't a goal stops the crate, so write an answer only for a goal that the compiler has
printed. If you can't ask the compiler, list the goals that you expect to stay open in a comment,
with the lemma that answers each. In `Invariants.antt`, loop names follow the rules in the skill:
`loop-VAR`, or the bare label. Label a loop to be sure of its name.

An answer looks like this:

```
use Rattle.CRATE.crate.needs as needs
pub f-GOAL {𝓁} : needs.f-GOAL-goal {𝓁}
f-GOAL known = …
```

- First put the crate's own lemmas into `default_tactic`, stated over the values that the code has.
  Many goals then need no answer.
- Many answers go into files of their own beside `Lib.antt`, which has to name them again with
  `pub from … use`, before its first definition.
- `known` has the facts under the names that the compiler prints: `known.STEP.ensures.value` or the
  name of the clause, `known.loop-i.invariant`, `known.element-xs.is`. After an `if` or a `match`,
  take `known.if-….branch` apart with `elim`. Under a `let` that needs a written type.
- A contract with named clauses has one goal for each clause. The second clause without a name is
  `ensures.unnamed-2`.
- A loop's field gets a number, as in `tables-3`, if its label is also the name of something else.
- `a × b × c` is flat: its parts are `.0`, `.1` and `.2`.
- All clauses of a function have the same number of patterns, also if its type shows an arrow only
  after a `let`.
- For an equation of two tuples write `◌≡◌ {A = …}`, or put one of them under a typed `let`.
- In an invariant, what a `for` over a vector has left is `now.LABEL-iterator`, or
  `now.VARIABLE-iterator` without a label.
- The next counter of `for i in a..b` is `(i + 1) % address_space target`. It is `i + 1` by
  `mod-eq_of_lt`, from the loop's test and the range of the length.
- Write `for k in 0..8usize`. Without the type the counter is an `i32`, which is an integer in a
  proof and no ℕ.
- A contract says `None` and `Some`. `none` and `some` are for `specs/`.
- A definition can't have the name of its own module. AnTT alone accepts that, and the compiler
  doesn't.
- For a fact about an element (`known.element-xs.is`) use `grind only`, since `omega` doesn't read it.

## Planted bugs

`faults.json` is a list of `{"name", "file", "old", "new", "breaks"}`. `old` occurs once in the
file, and `breaks` is the contract that has to refuse the change. With the change, the function must
get a new open goal, or the written answer to one of its goals must fail. `engine/tools/verify.py`
asks the compiler for that. Every one must also fail a test in `host.rs`, which
`engine/tools/faults.py` looks at. Two kinds are for the compiler alone. Those of `lemma_restart`,
since a program that compares less still ends with status 0. And those with `"only": "proof"`, which
show in no answer that a test could get. One with `"only": "tests"` is for the tests alone. It makes
the code slow and no answer wrong, and a contract doesn't speak of time.

## Checking

`engine/tools/setup-checker.sh` builds the proof checker, once. The scripts look for it at
`.local/bin/checker` and for Rattle's source at `.local/rattle-src`, at the top of this repository,
and `ANTT` and `RATTLE` name others. On a Mac the script applies `engine/tools/antt-mac.patch` first:
it changes how the checker names its cache, since a Mac has no `/proc`, and no rule of the logic.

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
