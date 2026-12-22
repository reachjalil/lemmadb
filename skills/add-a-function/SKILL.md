---
name: add-a-function
description: Add an SQL function to LemmaDB, such as split_part, reverse or lpad, with PostgreSQL's signature, its errors and its answers.
---

# Add a function

1. **Ask PostgreSQL first**, and don't recall it. What types does it take and give, and what does it do with an empty
   text, 0, a negative number, characters of several bytes, and NULL?

```sql
SELECT oid::regprocedure, prorettype::regtype, proisstrict FROM pg_proc WHERE proname = 'split_part';
SELECT split_part('a,b,c', ',', -1), split_part('abc', '', 1), split_part('a,b,c', ',', 4);
SELECT split_part('a,b,c', ',', 0);
```

2. **Write the test** into the file of `tests/sql/` that fits, such as `text.sql`, with what you just asked. PostgreSQL
   writes the answers, and our side has to fail before the change:

```sh
python3 tests/compare.py text --postgres      # writes text.out. Read what is new in it
python3 tests/compare.py text                 # shows where LemmaDB differs
```

3. **Name it** in `FUNCTIONS` in `crates/lemmadb/src/sql/bind.rs`: the name, the types of its arguments, the type of
   its result, and an operation. One line for each signature. The list goes by the alphabet, and the rules that choose
   among several signatures are PostgreSQL's and are there already.
4. **Do the work** in `crates/lemmadb/src/sql/eval.rs`: a new `Op`, and an arm in `on_text`, `on_numbers` or
   `on_floats`. It gets values of the types that you named. If an argument is NULL, so is the result, and your arm
   isn't asked. Only the operations up to `Concat` have their own idea of NULL.
5. **Check** `python3 tests/compare.py text`, then `./check` and `./check postgres`.
6. Add it to `tests/random_statements.py`, so that random questions use it, and to `CHANGELOG.md`.

What goes wrong most often:

- A length or a place counts characters in PostgreSQL, and bytes in Rust's `len`.
- Arithmetic on a number from outside can overflow. The answer is PostgreSQL's error and not a panic.
- A function whose arguments take several types needs a line for each, or `f(1)` says that it doesn't exist.
- An aggregate, which takes many rows, is something else: look for `string_agg` in the same files.

## Example: split_part

`split_part('a,b,c', ',', 2)` is `b`. It isn't there yet. This is all that it takes:

```rust
("split_part", &[Text, Text, Int4], Text, Op::SplitPart),      // in FUNCTIONS, and SplitPart in Op

// In on_text, where `text` is the first argument:
(Op::SplitPart, [_, Int(0)]) => return Err(Error::new("22023", "field position must not be zero")),
(Op::SplitPart, [Text(between), Int(place)]) => {
    let between = check_text(between)?;
    let parts = if between.is_empty() { vec![text] } else { text.split(between).collect() };
    // A negative place counts from the end, so -1 is the last part.
    let place = if *place > 0 { place - 1 } else { parts.len() as i64 + place };
    Text(parts.get(place as usize).copied().unwrap_or_default().into())
}
```
