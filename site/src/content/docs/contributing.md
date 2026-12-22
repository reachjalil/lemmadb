---
title: Contributing
description: What helps the project most right now, how to run the checks, and how a change gets in.
part: Change it
order: 10
source: true
---

Changes are welcome, whether you write them or a coding agent does. The checks are the same for both, and a person answers for each change.

## What helps most

- **A wrong answer.** Send the statements and what PostgreSQL 18 gives for them. This is the most useful thing you can do for a young database.
- **A driver or a tool that can't connect.** Say which one, and what it said.
- **A claim that says too much**, on this site or in the repository. Each one should be true to the letter.
- **A mistake that our tests miss.** Each part of the engine has a `faults.json` with small bugs that a test has to catch. If you find one that no test notices, we want it.
- **A missing feature.** [Extend it with an agent](/docs/agents) shows how one gets made, and [`ROADMAP.md`](https://github.com/reachjalil/lemmadb/blob/main/ROADMAP.md) says what is planned and what isn't.

Wrong answers and claims go to the [issues](https://github.com/reachjalil/lemmadb/issues). If you have found a way to break into something, write to [hello@lemmadb.com](mailto:hello@lemmadb.com) first.

## Run the checks

You need Python 3.10 or later, and Rust with its tools rustfmt and Clippy, which `rustup component add rustfmt clippy` installs. `./check postgres` also needs PostgreSQL 18.

```console
$ git clone https://github.com/reachjalil/lemmadb
$ cd lemmadb
$ ./check
```

It says what is missing, what failed and why. Some changes need more than that:

| Command | What it asks | When |
|---|---|---|
| `./check` | Is it formatted and free of warnings, do the tests pass, and do the examples on these pages still work? | Always |
| `./check postgres` | Does PostgreSQL 18 give the same answers? | What SQL does has changed |
| `./check engine` | Do the engine's own tests pass? | Something in `engine/` has changed |
| `./check bugs` | Do the tests catch each bug that we plant in the engine? | The same |
| `./check proofs` | [Does each theorem still hold?](/docs/proofs) | The same |

If you can't run one of them, say so and send the change anyway.

## How a change gets in

1. For a new statement, a new type or a change in `engine/`, open an issue first, so that two people don't write the same thing. A small fix needs none.
2. Make it do one thing, with a test that fails without it.
3. Send a pull request that says in plain words what changed and why.
4. A person reads it and asks whether it is worth its lines. LemmaDB stays small, so some good features will be turned down.

A check that fails is never made to pass by weakening it. If a test, a contract or a planted bug was wrong itself, change it and say why.

By sending a change you agree that it is under the Apache License 2.0, as the rest is.
