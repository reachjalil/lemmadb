---
name: add-a-type
description: Add an SQL type to LemmaDB, such as macaddr or bit. Covers how its values are kept, read, printed, cast and tested against PostgreSQL.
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
SELECT oid, typarray, typlen, format_type(oid, NULL) FROM pg_type WHERE typname = 'macaddr';
```

   Its array, `macaddr[]`, is there with that line, and needs nothing else. Then add `| 829` and `| 1040` to `pg_type` in
   `sql/system.txt`, and the number of its `btree` operator class to `pg_opclass`. `python3 tests/system.py` fills in the
   rest, and queries of PostgreSQL's catalog find the type.

3. **Fill in** `parse_in`, `print_in`, `receive`, `send`, `range` and `out_of_range`. The compiler asks for none of
   them, since each ends with an arm for all other types. In `parse_in` and `receive` that one is for arrays, so
   `malformed array literal` says that yours is missing there.
4. **Let the parser take it**: remove it from `TYPES` in `sql/parse.rs`, which are refused by name. If it is one of those
   in `crates/lemmadb/tests/missing.rs`, that test fails now, so take the type out there and out of its claim in
   `proofs/claims.json`.
5. **Settle its casts and operators** in `sql/bind.rs` (`widens`, `can_store`, `can_cast`, `short_name` for headings)
   and `sql/eval.rs` (`cast`). `grep -n Timestamptz crates/lemmadb/src/sql/*.rs` shows every place of another type.
   What PostgreSQL has and you leave out is refused as not supported, and never as something that doesn't exist.
   Nothing says so if you forget one of these:
   - `check_values` in `sql/mod.rs` refuses parameters. One that is kept as bytes needs an arm there. Without it all is
     well in SQL, and no driver can send a value of the type.
   - `total` in `sql/bind.rs` gives every type a `min` and a `max`. PostgreSQL has none for `boolean`, `uuid` and
     `macaddr`.
   - `known` in `sql/eval.rs` casts a constant only once, and in UTC. If the text goes by a setting of the session, as
     that of a timestamptz does, `has_to_wait` there has to say so.
6. **Test it against PostgreSQL**, with the texts that are most likely to go wrong:
   - `sql/types/postgres.txt` has a line for each text: the type, the text, and what PostgreSQL prints and sends, or its
     error.
   - `sql/types/tests.rs`: `check` takes values with their image, and tries text, bytes and order on random pairs.
     `arrays_sort_by_their_entries` needs a few texts of the type.
   - `tests/sql/types.sql` for casts, operators, columns and indexes. Then ask PostgreSQL, and compare:

```sh
python3 tests/compare.py types --postgres                         # writes types.out. Read what is new in it
python3 tests/compare.py types --program target/debug/lemmadb     # shows where the last `cargo build` differs
./check && ./check postgres
```

7. **Tell others**: add it to `VALUES` and `binary` in `tests/random_statements.py`, so that random questions use it and
   send it as drivers do, to the table of types in `site/src/content/docs/sql.md`, and to `CHANGELOG.md`.

## Example: macaddr

The address of a network card has six bytes, and PostgreSQL compares them one after the other. So they are the image:

```rust
(Type::Macaddr, 829, 1040, 6, &["macaddr"]),                                 // TYPES
Type::Macaddr => Value::Text(self.parse_mac(text)?),                         // parse_in. It has seven ways to write one
(Type::Macaddr, Value::Text(bytes)) => print_mac(bytes),                     // print_in
Type::Macaddr => Value::Text(exactly::<6>(bytes)?.to_vec()),                 // receive. `send` has nothing to do
Value::Text(bytes) => .. || *kind == Type::Macaddr && bytes.len() == 6,      // check_values
```

Without the arm in `print_in` the six bytes go to the client as they are. PostgreSQL shows both forms of a value with
`SELECT x, macaddr_send(x) FROM (SELECT '08002b:010203'::macaddr) AS t(x)`, and then these are lines of `postgres.txt`:

```text
macaddr | 08002b:010203 | 08:00:2b:01:02:03 | \x08002b010203
macaddr | 08:00:2b:01:02 | 22P02 invalid input syntax for type macaddr: "08:00:2b:01:02"
macaddr | 08:00:2b:01:02:100 | 22003 invalid octet value in "macaddr" value: "08:00:2b:01:02:100"
```

This leaves `trunc(macaddr)`, `~`, `&` and `|` open. PostgreSQL has them, so they have to be refused by name.
