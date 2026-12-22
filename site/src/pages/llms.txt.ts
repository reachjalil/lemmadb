import check from '../data/check.json';
import { all, count } from '../lib/facts';

export const GET = () =>
  new Response(`# LemmaDB

> A small PostgreSQL-style database engine written in Rattle, Anthropic's Rust-like language in which a program carries a proof of what it does. ${count(all.rattle)} lines of Rattle, with ${count(all.proof)} lines of statements and proofs. It is a research preview: don't keep data in it that you can't lose. Version 0.1 is being built now, and the source opens with it.

- Source language: Rattle (github.com/anthropics/rattle). A script takes the contracts out and writes plain Rust, so that the engine also builds with cargo on machines that Rattle doesn't support.
- Proved design: AnTT, Rattle's proof checker, accepted ${check.modules} modules of statements and proofs on ${check.date}, from an empty cache, in ${check.seconds} seconds. They cover crash recovery, snapshot isolation, index scans, query plans, key order, locks and cleanup.
- Not proved: that the code follows the design. The Rattle compiler has not accepted the engine yet. The code is tested.
- The main theorem: "durable : committed (recover db.log).0 ≡ committed db". Recovering from the log alone gives the committed rows, for every database that calls can reach.
- Isolation levels: READ COMMITTED and REPEATABLE READ (snapshot isolation, so write skew is possible). No SERIALIZABLE.
- Not there yet: SQL text, storage on disk and the PostgreSQL protocol. They are being built, in plain Rust around the engine.
- License: Apache-2.0. An independent project, not affiliated with PostgreSQL or Anthropic. Contact: hello@lemmadb.com
`);
