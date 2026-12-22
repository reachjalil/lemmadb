---
name: change-the-engine
description: Change LemmaDB's engine, the Rattle source in engine/, with its contract, a theorem, a test and a planted bug. For visibility, locks, indexes, the log, recovery, query plans and operators.
---

# Change the engine

[engine/DESIGN.md](../../engine/DESIGN.md) says which crate does what, and [engine/WRITING.md](../../engine/WRITING.md)
has the rules of Rattle and AnTT. `crates/lemmadb-core` is generated, so never edit it.

1. **Say what it means** in `CRATE/specs/`, as a plain function on lists and numbers.
2. **Write the code** in `CRATE/src/`, with `ensures { result ≡ specs.NAME .. }` and no `requires` if it is public.
3. **Give a loop its invariant** in `CRATE/proofs/Invariants.antt`, as `filter` in `lemma_exec` has one.
4. **State a theorem** in `CRATE/specs/Lemmas/` that says what this is good for. See
   [state-a-theorem](../state-a-theorem/SKILL.md).
5. **Test it** in `CRATE/tests/host.rs`, against a reference that shares no code with the engine.
6. **Plant a bug** in `CRATE/faults.json`: the mistake that is easiest to make. `old` occurs once in the file.
7. **Check it**, and generate the plain Rust:

```sh
engine/tools/host.sh lemma_exec             # the tests, in seconds
python3 engine/tools/faults.py lemma_exec   # every planted bug has to be caught
engine/tools/lemmas.sh lemma_exec           # the theorems. engine/tools/setup-checker.sh gets the checker
python3 engine/tools/agree.py --parts       # does the contract say what the code does? Without --parts for lemma_core
python3 engine/tools/generate.py            # writes crates/lemmadb-core
./check && ./check engine && ./check bugs && ./check proofs
```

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
`compared`. That was right as long as NULL was always unknown. The contract of `eval` says `compared op (cell column
row) value`, so `eval` has to change too, and its old shortcut is the bug to plant:

```json
{ "name": "a_short_row_is_unknown", "file": "src/lib.rt",
  "old": "compared(*op, if *column < row.len() { &row[*column] } else { &none }, value)",
  "new": "if *column < row.len() { compared(*op, &row[*column], value) } else { 2 }", "breaks": "eval" }
```

The theorem says in `specs/Lemmas/Truth.antt` what the operator is for:

```antt
from Rattle.lemma_row.specs.Lemmas.Order use compare_equal

pub same-exact : (a b : Value) → compared 6 a b ≡ 1 → a ≡ b
same-exact a b is = (compare_equal a b).0 grind
```
