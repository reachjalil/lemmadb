---
name: change-the-engine
description: Change LemmaDB's engine, the Rattle source in engine/, with its contract, a theorem, a test and a planted bug. For visibility, locks, indexes, the log, recovery, query plans and operators.
---

# Change the engine

[engine/DESIGN.md](../../engine/DESIGN.md) says which crate does what, and [engine/WRITING.md](../../engine/WRITING.md)
has the rules of Rattle and AnTT. `crates/lemmadb-core` is generated, so never edit it.

1. **Say what it means** in `CRATE/specs/`, as a plain function on lists and numbers.
2. **Write the code** in `CRATE/src/`, with `ensures { result ≡ specs.NAME .. }` and no `requires` if it is public. A new
   public function also gets a call in `lemma_restart`, so that the compiler's verdict on a whole program covers it.
3. **Give a loop its invariant** in `CRATE/proofs/Invariants.antt`, as `filter` in `lemma_exec` has one.
4. **State a theorem** in `CRATE/specs/Lemmas/` that says what this is good for. See
   [state-a-theorem](../state-a-theorem/SKILL.md).
5. **Test it** in `CRATE/tests/host.rs`, against a reference that shares no code with the engine.
6. **Plant a bug** in `CRATE/faults.json`: the mistake that is easiest to make. `old` occurs once in the file.
7. **Check it**, and generate the plain Rust:

```sh
engine/tools/host.sh lemma_exec             # the tests, in seconds
python3 engine/tools/faults.py lemma_exec   # every planted bug has to be caught
engine/tools/lemmas.sh                      # every theorem, since other crates rely on this one. ./check proofs
                                            # gets the checker first
python3 engine/tools/agree.py --parts       # does the contract say what the code does? Without --parts for lemma_core
python3 engine/tools/generate.py            # writes crates/lemmadb-core
./check && ./check engine && ./check bugs && ./check proofs
```

`./check` now says of each proved-code claim that the Rattle compiler hasn't accepted the code as it is. That's right, since any
change in `engine/` makes its record old. In a pull request GitHub's machine asks it again, in the workflow `rattle`. An open goal
comes back in its log with its text. If all is accepted, put the file `rattle.json` of that run into `proofs/results/` and run
`python3 proofs/table.py`. On x86-64 Linux you can do the same yourself, with
[two commands](../../docs/run.md#check-the-code).

## Example: IS NOT DISTINCT FROM

`Pred::Compare` in `lemma_exec` has operators 0 to 5, and to all of them NULL is unknown. Number 6 shall take two
NULLs as the same. The engine doesn't have it, so you can try this. In `specs/Lib.antt` and `src/lib.rt`:

```antt
compared op a b = cond (eqb op 6) (cond (eqb (compare a b) 1) 1 0) (.. as it was ..)
```

```rattle
    if op == 6 {
        return if compare(a, b) == 1 { 1 } else { 0 };
    }
```

The reference `truth` in `tests/host.rs` gets `if *op == 6 { return Some(x == *v); }`. Then `host.sh lemma_exec` says
`Compare(1, 6, Null) of [Int(5)]`, left 2, right 1. `eval` gives 2 for a row without the column and never asks
`compared`, which was right as long as NULL was always unknown. Correct it, and the old shortcut is the bug to plant:

```json
{ "name": "a_short_row_is_unknown", "file": "src/lib.rt",
  "old": "compared(*op, if *column < row.len() { &row[*column] } else { &none }, value)",
  "new": "if *column < row.len() { compared(*op, &row[*column], value) } else { 2 }", "breaks": "eval" }
```

Now every test passes, those of `lemma_core` too, and it is still wrong. `engine/tools/lemmas.sh lemma_core` refuses
`Bounding.antt` and names the case: `a` = `Null`, `op` = `6`, `b` = `Null`. `ceiling` in `lemma_core/src/plan.rt` leaves
NULL out for every comparison, so with an index the new operator would never find one. Correct `ceiling` and its
definition in `specs/Plan.antt`, and let the random histories in `lemma_core/tests/host.rs` use the operator.
