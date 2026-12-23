---
name: add-a-function
description: Add one of PostgreSQL's SQL functions to LemmaDB, with its signature, its errors and its answers.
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
   A function of one number or two goes into `MATH` below it, with all types that it takes.
4. **Do the work** in `crates/lemmadb/src/sql/eval.rs`: a new `Op`, and an arm in `on_text`. What takes more than a few
   lines has a function in `sql/text.rs`, as `translate` does. One of `MATH` gets a new `Math` instead, and an arm in
   `call` in `sql/types/float.rs` or `sql/types/numeric.rs`. It gets values of the types that you named. If an argument
   is NULL, so is the result, and your arm isn't asked. Only the operations up to `Concat` have their own idea of NULL.
5. **Tell others**: give it a line in the table of functions in `site/src/content/docs/sql.md`, whose examples `./check`
   tries, one in `tests/random_statements.py`, so that random questions use it, and a word in `CHANGELOG.md`.
6. **Check** `python3 tests/compare.py text`, then `./check` and `./check postgres`.

What goes wrong most often:

- A length or a place counts characters in PostgreSQL, and bytes in Rust's `len`.
- Arithmetic on a number from outside can overflow. The answer is PostgreSQL's error and not a panic.
- A function in `FUNCTIONS` whose arguments take several types needs a line for each, or `f(1)` says that it doesn't
  exist.
- An aggregate, which takes many rows, is something else: look for `string_agg` in the same files.

## Example: split_part

`split_part('a,b,c', ',', 2)` is `b`. LemmaDB has it by now, and this is all that it took. `Op::Split` is its operation,
and `part_of` does the work:

```rust
("split_part", &[Text, Text, Int4], Text, Op::Split),      // in FUNCTIONS, and Split in Op

// In on_text, where `text` is the first argument:
(Op::Split, [Text(between), Int(place)]) => Text(part_of(text, check_text(between)?, *place)?.into()),

fn part_of<'a>(text: &'a str, between: &str, place: i64) -> Result<&'a str, Error> {
    let parts = || text.split(between);
    let place = match place {
        0 => return Err(Error::new("22023", "field position must not be zero")),
        1 | -1 if between.is_empty() => return Ok(text),
        _ if between.is_empty() => return Ok(""),
        1.. => place - 1,
        _ => parts().count() as i64 + place,
    };
    Ok(usize::try_from(place).ok().and_then(|place| parts().nth(place)).unwrap_or(""))
}
```
