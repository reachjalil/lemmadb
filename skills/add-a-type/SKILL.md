---
name: add-a-type
description: Add an SQL type to LemmaDB, such as time or json. Covers how its values are kept, read, printed, cast and tested against PostgreSQL.
---

# Add a type

The engine has four kinds of value: NULL, boolean, 64-bit integer and a string of bytes. A type of SQL is a way to
write its values as one of these, its image. **Two values have to compare as their images do**, and to be equal only
if PostgreSQL says that they are. Then `=`, ORDER BY, DISTINCT and indexes are right without a change of the engine,
and its theorems hold as they are. Some values are equal and print differently, as 1.0 and 1.00 do. What tells them
apart goes to the end of the image then, and `Type::has_twins` and `Type::bare` in `types.rs` keep it out of each
comparison. Only a key and an index are refused. If no image does any of that, keep the values and refuse to compare them.

1. **Choose the image**, and add it to the table at the top of `crates/lemmadb/src/sql/types.rs`.
2. **Name the type** there, in `Type` and in `TYPES`. Messages use the first of its names. PostgreSQL knows the rest:

```sql
SELECT oid, typarray, typlen, format_type(oid, NULL) FROM pg_type WHERE typname = 'time';
```

   Its array, `time[]`, is there with that line, and needs nothing else. Then add `| 1083` and `| 1183` to `pg_type` in
   `sql/system.txt`, and the number of its `btree` operator class to `pg_opclass`. `python3 tests/system.py` fills in the
   rest, and queries of PostgreSQL's catalog find the type.

3. **Fill in** `parse`, `print`, `receive`, `send`, `range` and `out_of_range`. The compiler asks only for `parse`
   and `receive`, since the others end with an arm for all other types.
4. **Let the parser take it**: remove it from `TYPES` in `sql/parse.rs`, which are refused by name. A name of several
   words, such as `time without time zone`, goes into `LONG_TYPES`. Then `crates/lemmadb/tests/missing.rs` fails, so
   take the type out of that list and out of its claim in `proofs/claims.json`.
5. **Settle its casts and operators** in `sql/bind.rs` (`widens`, `can_store`, `can_cast`, `short_name` for headings)
   and `sql/eval.rs` (`cast`). `grep -n Timestamptz crates/lemmadb/src/sql/*.rs` shows every place of another type.
   What PostgreSQL has and you leave out is refused as not supported, and never as something that doesn't exist.
6. **Test it against PostgreSQL**, with the texts that are most likely to go wrong:
   - `sql/types/postgres.txt` has a line for each text: the type, the text, and what PostgreSQL prints and sends, or its
     error. The line begins with `!` if LemmaDB refuses what PostgreSQL takes.
   - `sql/types/tests.rs`: `check` takes values with their image, and tries text, bytes and order on random pairs.
   - `tests/sql/types.sql` for casts, operators, columns and indexes. Then ask PostgreSQL, and compare:

```sh
python3 tests/compare.py types --postgres      # writes types.out. Read what is new in it
python3 tests/compare.py types
./check && ./check postgres
```

7. Add the type to `tests/random_statements.py`, so that random questions use it, and to `CHANGELOG.md`.

## Example: time

The time of day isn't there yet. Its image is the microseconds since midnight. Most of the work is there already:

```rust
(Type::Time, 1083, 1183, 8, &["time without time zone", "time"]),            // TYPES
Type::Time => Value::Int(self.parse_clock(text)?),                           // parse, with read_clock in types/time.rs
(Type::Time, Value::Int(number)) => time::print_clock(*number as u64, 2),    // print
Type::Time => 0..=DAY,                                                       // range
```

Some of its lines in `postgres.txt` follow. Without the arm in `print`, the first one fails with `45000000000`. This
leaves `timestamp::time`, `date + time` and `time - time` open, so they have to be refused:

```text
time | 12:30 | 12:30:00 | \x0000000a7a358200
time | 24:00 | 24:00:00 | \x000000141dd76000
!time | 12:30 PM | 12:30:00 | \x0000000a7a358200
```
