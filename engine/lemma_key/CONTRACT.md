# Index keys: what holds, and for which keys

`encode_key` turns the indexed columns of a row into bytes that sort as the rows do. Every
byte of a descending column is flipped. [What is known about it](../../proofs/README.md#keys)
says what was proved about these bytes, and what was tested.

- The order, equality and prefix claims are for two keys with the same `desc`, as in one
  index. Keys written in different directions say nothing about each other.
- NULL is last in an ascending column and first in a descending one, as in PostgreSQL by
  default. The interface has no `NULLS FIRST` or `NULLS LAST`.
- Text sorts by its bytes, as with `COLLATE "C"`, and needn't be UTF-8.
- A key has no version, column count or directions in it, and this crate has no decoder.
- The key of a row's first columns is a prefix of the whole key, since columns have nothing
  between them. So "no key is a prefix of another" holds only for one column count.
- The theorems assume that integers fit in 64 bits and that text holds bytes, which the types
  in `src/` ensure.
