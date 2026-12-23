# Roadmap

LemmaDB is a research preview. This page says where it is going, without dates.

The question behind it: can a database core be small enough to read, have a design that a proof checker has
accepted, and grow through changes that nobody has to take on trust, whoever wrote them?

## Now: 0.1

- SQL for tables, keys, checks, indexes, joins, grouping and transactions, with PostgreSQL's answers and
  PostgreSQL's errors. The rest of SQL is refused with an error that names it.
- A log on disk that holds every commit before anyone hears of it, and recovery after a crash at any byte.
- PostgreSQL's protocol, so that `psql` can connect, and programs with a driver for PostgreSQL.
- Theorems about the engine's design that anyone can check again with one command.
- The engine's source, accepted by the Rattle compiler against its contracts, and
  [a whole program](engine/DESIGN.md#one-whole-program) that links it and has a verdict of its own.

## Next

- **A proof that nobody hears of a commit before it is flushed.** That step is plain Rust today, so tests are all that
  stands behind it. It has to be written in Rattle, with a contract that says what a file and a flush are. A small
  model of both is there already, with a proof that it's enough to wait for the flush.
- **`SELECT .. FOR UPDATE` and foreign keys.** The engine has the locks on rows that both need, with theorems about them.
  No SELECT asks for one yet.
- **More of PostgreSQL's SQL,** such as `ALTER TABLE`, correlated subqueries, `numeric`, `interval`, `COPY` and
  savepoints. [A record](proofs/results/corpus.json) names many more.
- **Passwords and TLS**, so that a server can listen to more than its own machine.
- **A log format that lasts.** A later release has to read every log of an earlier one. What is missing is this promise,
  and old logs that every release is tested with. The other way round, a release refuses a log that it can't read whole,
  and leaves it as it is.

[PROMPTS.md](PROMPTS.md) has several of these as tasks for a coding agent.

## Later

- Tables that are larger than memory. Today all rows are in memory, and the log is on disk.
- `SERIALIZABLE`, with its theorem. Today two transactions can each read what the other one writes.
- The engine inside other programs, through a small C interface.

## Not planned

- Replication, failover, routing, connection pooling, hosting, or anything across machines or regions. LemmaDB
  is one program with one folder. The engine hands out its log as bytes, so a host can build such things on it.
- Being all of PostgreSQL. Extensions, stored procedures and every catalog table are another project's work.
- Dependencies. Everything that runs should fit in one reader's head.
- Answers that are nearly right. What can't be done as PostgreSQL does it is refused.
