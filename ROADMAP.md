# Roadmap

LemmaDB is a research preview. This page says where it is going, without dates.

The question behind it: can a database core be small enough to read, have a design that a proof checker has
accepted, and grow through changes that nobody has to take on trust, whoever wrote them?

## Now

- SQL for tables, keys, checks, indexes and sequences, joins, `WITH`, grouping, arrays, JSON, dates and intervals, and
  transactions with savepoints, with PostgreSQL's answers and PostgreSQL's errors. The rest of SQL is refused with an
  error that names it.
- A log on disk that holds every commit before anyone hears of it, and recovery after a crash at any byte. Each release
  opens the logs of the ones before it, from 0.1.0 on.
- PostgreSQL's protocol, so that `psql` can connect, and programs with a driver for PostgreSQL. One server keeps several
  databases, and statements that only read run side by side.
- Theorems about the engine's design that anyone can check again with one command.
- The engine's source, accepted by the Rattle compiler against its contracts, and
  [a whole program](engine/DESIGN.md#one-whole-program) that links it and has a verdict of its own.

## Next

- **A proof that nobody hears of a commit before it is flushed.** Which calls change the files, and in which order, is decided
  in [proved code](engine/DESIGN.md#what-a-crash-leaves). But plain Rust makes these calls and holds back the answers, so tests
  are all that stands behind that. There is a proof already that it's enough to wait for the flush.
- **Foreign keys and `SELECT .. FOR UPDATE`.** The engine has the locks on rows that both need, with theorems about them.
  No SELECT asks for one yet.
- **What frameworks and their tools ask for most**: window functions, enums and the rest of the catalog.
  [A record](proofs/results/corpus.json) names many more.
- **Less work for each statement.** A prepared statement is bound to its tables anew each time that it runs, which is
  about half of what it takes to read one row.
- **Passwords and TLS**, so that a server can listen to more than its own machine.

[PROMPTS.md](PROMPTS.md) has tasks of this kind for a coding agent.

## Later

- Tables that are larger than memory. Today all rows are in memory, and the log is on disk.
- `SERIALIZABLE`, with its theorem. Today two transactions can each read what the other one writes.
- The engine inside other programs, through a small C interface.

## Not planned

- Replication, failover, routing, connection pooling or hosting. LemmaDB is one program with one folder on one
  machine.
- Being all of PostgreSQL. Extensions, stored procedures and every catalog table are another project's work.
- Dependencies. Everything that runs should fit in one reader's head.
- Answers that are nearly right. What can't be done as PostgreSQL does it is refused.
