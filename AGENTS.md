# For agents working on LemmaDB

LemmaDB is a small PostgreSQL-style database engine in Rattle, with theorems about its design. Read
[README.md](README.md), then [engine/DESIGN.md](engine/DESIGN.md). [CONTRIBUTING.md](CONTRIBUTING.md) has the commands.

- `engine/**/*.rt` is the engine and `engine/**/*.antt` its statements and proofs. `crates/lemmadb-core` is written by
  `engine/tools/generate.py`: change the Rattle and run that.
- Run the tests of each part you changed, and its planted bugs if you changed its code or its tests.
- Never weaken a statement, a test or a planted bug to make a check pass. If a statement is wrong, say so first.
- "Proved code" needs the Rattle compiler's verdict in `proofs/results/rattle.json`. A theorem that the proof checker
  accepted is "proved design". Everything else is tested, trusted or missing.
- Take numbers from `proofs/results/` or measure them. `proofs/README.md` is written by `proofs/table.py`.
- Everything here is public, commit messages too: no secrets, personal paths, private addresses or names of customers.
- Pull and rebase before you push, keep commits small, and don't rewrite `main`.
