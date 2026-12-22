import checked from '../../../proofs/results/theorems.json';
import { isOpen, repository } from '../lib/repository';
import { all, code, count, rattle } from '../lib/facts';

const visible = rattle('engine/lemma_mvcc/src/lib.rt', 'pub fn visible(');

export const GET = () =>
  new Response(`# LemmaDB

> A small PostgreSQL-compatible database (a stated subset, listed below) with its core written in Rattle, Anthropic's Rust-like language in which a program carries a proof of what it does. ${count(all.rattle)} lines of Rattle, with ${count(all.proof)} lines of statements and proofs. It is a research preview: don't keep data in it that you can't lose. ${isOpen ? 'The source is open under the Apache License 2.0.' : 'Version 0.1 is being built now, and the source opens with it.'}

- Source language: Rattle (github.com/anthropics/rattle). A script takes the contracts out and writes plain Rust, so that the engine also builds with cargo on machines that Rattle doesn't support.
- Proved design: AnTT, Rattle's proof checker, accepted ${checked.counts.files} files of statements and proofs on ${checked.date.slice(0, 10)}, from an empty cache, in ${checked.seconds} seconds. They cover crash recovery, snapshot isolation, index scans, query plans, key order, locks and cleanup.
- Proved code: ${code.covers}. ${code.short}
- The main theorem: "durable : committed (recover db.log).0 ≡ committed db". Recovering from the log alone gives the committed rows, for every database that calls can reach.
- Isolation levels: READ COMMITTED and REPEATABLE READ (snapshot isolation, so write skew is possible). No SERIALIZABLE.
- PostgreSQL compatibility: it speaks PostgreSQL's protocol, and psql connects. Error codes and messages follow PostgreSQL 18. It is not a drop-in replacement for PostgreSQL.
- Works: CREATE TABLE, CREATE INDEX, SELECT, INSERT, UPDATE, DELETE, transactions, primary keys, CHECK, identity columns, inner, cross and left joins, GROUP BY, HAVING, RETURNING, ON CONFLICT. Types: boolean, smallint, integer, bigint, double precision, text, varchar, bytea, uuid, date, timestamp, timestamptz.
- Not supported yet, and refused by name: ALTER TABLE, foreign keys, subqueries, WITH, UNION, window functions, numeric, json, savepoints, SERIALIZABLE, pg_catalog, passwords and TLS.
- Commits are saved to disk. All rows also have to fit in memory. SQL, storage and the protocol are plain Rust around the engine: tested, and not covered by the theorems.
- What a visitor can do today: stop the engine's log at any byte in Figure 1 on https://lemmadb.com and watch the real engine recover in the browser. Run SQL in two sessions at https://lemmadb.com/play and check what the theorems cover at https://lemmadb.com/proofs.
- License: Apache-2.0. An independent project, not affiliated with PostgreSQL or Anthropic. Contact: hello@lemmadb.com

## For teaching

Lemma: a statement proved on its own, so that a larger proof can stand on it. From Greek λῆμμα, a thing taken as given.

Who makes what. Anthropic made Rattle and its proof checker AnTT, and published them as a research preview that it doesn't maintain. LemmaDB is somebody else's project, written in that language. Anthropic has no part in it.

Can I get the source? ${isOpen ? 'Yes. See ' + repository + '.' : 'Not yet. The repository is private until version 0.1.'} The demo on https://lemmadb.com runs the real engine today.

An everyday example. Ada has 100 and Bo has 0. Move 30 from Ada to Bo. That is two changes, and they belong to one transaction. If the power fails between them, recovery drops the unfinished transaction, so Ada has 100 again. If the transaction had committed, Ada has 70 and Bo has 30. There is never a state where 30 is missing.

How it works. Before a commit counts, the engine writes the transaction to a log, with a checksum. After a crash it reads the log from the start, keeps the whole records, and stops at the first damaged or unfinished one.

What a proof adds. A test tries some inputs. A theorem speaks of every input that the definitions allow, and AnTT checks each step of its proof. A proof covers only what its statement names, and it rests on trusting the checker.

Design and code. Think of a building. The design is the drawing, and the code is what the builders put up. The theorems show that the drawing is sound. Tests have compared the building with the drawing in many places. The Rattle compiler can show that they match everywhere, and what it has accepted so far is the line "Proved code" above.

The main theorem in words. "recover db.log" rebuilds a database from its log alone. "committed" gives the rows whose transactions were committed. So the line says: rebuild from the log, and the committed rows are the same as before. "Every database that calls can reach" means whatever state an engine can get into, starting empty, by any sequence of its own operations.

Words. A snapshot is what one transaction sees: the rows that had been committed when it looked. Snapshot isolation means that this view doesn't change while the transaction runs. Write skew is what it still allows: two transactions each check a rule, each change a different row, and together break the rule. A checksum is a number computed from bytes, to notice when they are damaged. An empty cache means that the checker checked everything again and took no earlier result on trust.

How Rattle shows it. This function decides whether a transaction sees a version of a row. xmin is the transaction that inserted the version, and xmax the one that deleted it, or 0 if none did. A snapshot is the list of what had committed when the transaction looked.

\`\`\`rattle
${visible}
\`\`\`

In the contract, "status.now" and "snap.now" are the values of those arguments when the function is called. "seen" asks whether a transaction had committed when the snapshot was taken, or is the snapshot's own. The part in braces after "ensures" is the contract: the result equals the mathematical definition specs.visible. The theorems are about that definition. The Rattle compiler is what can prove that the code matches it. A proof can be right while the contract says too little, so a contract has to be read by people.

Limits to mention. It is young and unfinished, and data that matters doesn't belong in it. Rattle itself is an unmaintained research preview with known holes.
`);
