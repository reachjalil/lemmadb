---
name: state-a-theorem
description: Write a lemma about LemmaDB's design in AnTT and have the proof checker accept it. For a new claim about the engine, or before code that relies on a fact, such as a range scan.
---

# State a theorem

A theorem here is about the definitions in `engine/CRATE/specs/`, which the contracts name. It says something about the
design, and nothing about the code. That the code follows it is another proof, which only the Rattle compiler can check.

`engine/tools/setup-checker.sh` makes the checker, once. AnTT's own guide is then in
`.local/rattle-src/skills/antt/SKILL.md`, and [engine/WRITING.md](../../engine/WRITING.md) says what we learned.

1. **Say it in one sentence** that a user would care about, and find its words in `specs/Lib.antt`.
2. **Look for it.** `grep -rn "^pub" engine/CRATE/specs/Lemmas` lists what there is to build on.
3. **Write the statement** in a file under `specs/Lemmas/`, with a hole such as `?here` for the proof. Name a new file in
   `specs/Lemmas.antt`. `engine/tools/lemmas.sh --goals lemma_key` then prints the goal.
4. **Try to break it** before you prove it. Think of the empty list, NULL and lists of different lengths. A premise
   that nothing can meet makes a theorem that says nothing.
5. **Prove it** along the definition: one clause for each clause of the function, `grind` or `omega` for what is
   left, and `rw` with the lemma itself on the rest of the list. Give the ends of the lists as clauses too.
6. **Have it checked**, and see that a false variant is refused:

```sh
engine/tools/lemmas.sh lemma_key      # "ok" for each file. A hole that is left is refused
./check proofs                        # all theorems from nothing, without the checker's cache
```

7. **Claim only this.** Add the claim to `proofs/claims.json` with its exact condition, and run
   `python3 proofs/table.py`. A theorem is `proved-design`, whatever else is true.

Don't use `axiom`, `postulate` or `unproved`. `./check engine` refuses a source that has one of them.

## Example: the first columns of an index

An index on (a, b) can answer `WHERE a = 1`, since the key of (1) is the beginning of the key of every (1, b). The
engine's own proof goes another way, so this isn't there yet. `parts row desc` in `lemma_key` are the bytes of a row,
where `desc` says which columns descend. The lemma is a new file, with `pub mod Prefix` in `specs/Lemmas.antt`:

```antt
-- engine/lemma_key/specs/Lemmas/Prefix.antt
-- The key of a row's first columns is the beginning of the key of the whole row.
from Rattle.lemma_key.specs use directed, part, parts
from Rattle.lemma_row.types use Value
from native.List use length
from std.Bool use Bool
from std.List use List, [], append_assoc, ◌++◌, ◌∷◌
from std.Path use refl, sym, ◌≡◌

pub parts_append : (front back : List Value) (desc more : List Bool) → length front ≡ length desc
    → parts (front ++ back) (desc ++ more) ≡ parts front desc ++ parts back more
parts_append [] _ [] _ _ = refl
parts_append [] _ (_ ∷ _) _ same = absurd omega
parts_append (_ ∷ _) _ [] _ same = absurd omega
parts_append (v ∷ front) back (d ∷ desc) more same =
    rw (parts_append front back desc more omega)
      (sym (append_assoc (directed d (part v)) (parts front desc) (parts back more)))
```
