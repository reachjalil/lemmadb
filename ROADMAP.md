# Roadmap

LemmaDB is a research preview. This page says where it is going, without dates.

The question behind it: can a database core be small enough to read, have a design that a proof checker has
accepted, and grow through changes that nobody has to take on trust, whoever wrote them?

## Now: 0.1

- SQL for tables, keys, checks, indexes, joins, grouping and transactions, with PostgreSQL's answers and
  PostgreSQL's errors. The rest of SQL is refused by name.
- A log on disk that holds every commit before anyone hears of it, and recovery after a crash at any byte.
- PostgreSQL's protocol, so that `psql` and ordinary drivers can connect.
- Theorems about the engine's design that anyone can check again with one command.
- The engine's code, accepted by the Rattle compiler against its contracts.

## Next

- **One whole program that is verified.** The engine is a library, and Rattle's authors advise to rely on a library's
  contracts only from a program that is verified itself. It shall say in one contract what the theorems and the code say
  together: whatever calls were made, recovery from the log gives back every committed row.
- **The compiler's verdict on each change**, on a machine that everybody can watch, as it is with the proof checker today.
- **Locks on rows**, for `SELECT .. FOR UPDATE`, with the theorem that a lock changes nothing that anyone sees.
- **The SQL that is missed most:** `ALTER TABLE`, subqueries, `numeric`, `interval`, `COPY` and savepoints.
- **Passwords and TLS**, so that a server can listen to more than its own machine.
- **A log format that lasts.** The log says in which version of the format it is written. What is missing is the
  promise, and old files that every later release has to read.

[PROMPTS.md](PROMPTS.md) has several of these as tasks for a coding agent.

## Later

- Tables that are larger than memory. Today all rows are in memory, and the log is on disk.
- `SERIALIZABLE`, with its theorem. Today two transactions can each read what the other one writes.
- A proof for more than the engine: that the Rust around it flushes the log before it answers.
- The engine inside other programs, through a small C interface.

## Not planned

- Replication, failover, routing, connection pooling, hosting, or anything across machines or regions. LemmaDB
  is one program with one folder. The engine hands out its log as bytes, so a host can build such things on it.
- Being all of PostgreSQL. Extensions, stored procedures and every catalog table are another project's work.
- Dependencies. Everything that runs should fit in one reader's head.
- Answers that are nearly right. What can't be done as PostgreSQL does it is refused.
