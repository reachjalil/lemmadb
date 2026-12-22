# lemma_wal: the log's checksum, frames and recovery

[What is known about it](../../proofs/README.md#log) says what was proved about this log, and
what was tested. No Rattle compiler has accepted the code yet.

## The frame

| Offset | Bytes | Field |
|---:|---:|---|
| 0 | 4 | Magic number, `LMW1` |
| 4 | 4 | Length of the payload, up to 64 MiB |
| 8 | 8 | LSN |
| 16 | 4 | CRC-32C of the length, the LSN and the payload |
| 20 | | Payload |

Every number has its highest byte first. The checksum leaves out the magic number,
because recovery compares it with a constant.

## What the contracts promise

- `crc32c` and `crc32c_by_bits` equal division of the message by the Castagnoli
  polynomial, one bit at a time. The first uses a table and the second doesn't.
- `append_frame` adds one frame. For a payload over `MAX_PAYLOAD` it returns false
  and changes nothing. It doesn't check that the LSN is the next one.
- `recover` returns the payloads of LSN 1, 2, 3 and so on, up to the first byte that
  isn't part of a whole, valid, next frame, and the length of those frames.

The theorems in `specs/Lemmas/Recovering.antt` say what follows from this for every log: a
written log comes back whole, a log cut at any byte keeps exactly its whole frames, bytes
after good frames never lose one, and the frames of the answer are the bytes that were read.

## What isn't promised

- Damage that keeps the checksum right isn't noticed. One changed byte in the payload never
  does that, and neither does any change to the header that keeps the length: there are
  theorems about both. A changed length moves the end of the frame, and the checksum could
  match there by chance, about once in 4 billion.
- If the log ends inside a frame, the length shows that bytes are missing. If something else
  stands behind the cut, such as the zeros of a file that has room for more, only the
  checksum can show it.
- CRC-32C isn't cryptographic. Anyone who can write the log can forge a frame.
- A log that ends early at the end of a frame looks complete. Recovery can't tell
  that later frames were lost.
- Nothing here writes to a disk or waits for one. The caller has to flush.

A frame has no name of the log it belongs to. So a frame that somebody copies in from another
log is accepted if its number fits.
