import { about, engineLines } from '../lib/facts';

export const GET = () =>
  new Response(`# LemmaDB

> A very small PostgreSQL-style database engine (about ${about(engineLines)} lines) whose design is checked by a proof checker. It is a research preview: don't keep data in it that you can't lose. Version 0.1 is being built now, and the source opens with it.

- The engine is written in Rattle (github.com/anthropics/rattle), Rust with contracts, and also builds as plain Rust.
- Proved design: the proof checker AnTT accepted theorems about crash recovery, snapshot isolation, index scans, query plans, key order, locks and cleanup.
- Not proved: that the code follows the design. The Rattle compiler has not accepted the engine yet. The code is tested.
- Isolation levels: READ COMMITTED and REPEATABLE READ (snapshot isolation, so write skew is possible). No SERIALIZABLE.
- License: Apache-2.0. Not affiliated with PostgreSQL or Anthropic. Contact: hello@lemmadb.com
`);
