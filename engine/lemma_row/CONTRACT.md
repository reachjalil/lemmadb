# Row bytes: what a stored row looks like

`encode_row` writes a row as bytes, and `decode_row` reads them back. It accepts only what
`encode_row` writes, so each row has exactly one form: if `decode_row b = r`, then
`encode_row r = b`. [What is known about it](../../proofs/README.md#rows) says what was proved
about these bytes, and what was tested.

| Offset | Bytes | Field |
|---:|---:|---|
| 0 | 1 | Version, 1 |
| 1 | 2 | How many columns, lowest byte first |
| 3 | one bit for each column, rounded up | The mask: a set bit is a NULL |
| after the mask | | Each column that isn't NULL: a tag, then its value |

| Tag | Kind | Value |
|---:|---|---|
| 1 | boolean | One byte, 0 or 1 |
| 4 | 64-bit integer | Eight bytes, lowest first, two's complement |
| 9 | text | Its length in groups of seven bits, lowest first, and then the bytes |

What the reader refuses, so that no two inputs hold one row:

- bytes after the last column, and mask bits after the last column
- a boolean byte above 1
- a length with a needless last group of 0
- any other tag

`Text` is bytes, and needn't be UTF-8. `encode_row` returns `None` for a text of 4 GiB or
more, and for more than 65,535 columns.

`compare` orders values of different kinds by `rank`, so that the order is total. PostgreSQL
has no such comparison, and a column never holds two kinds.
