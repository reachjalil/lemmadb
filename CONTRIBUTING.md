# Contributing

Changes are welcome, whether you write them or a coding agent does. Machines judge every change in the same
way, and a person answers for it. You don't have to know how to write proofs.

## Good ways to start

- **Break it.** Make LemmaDB lose a committed row, show a row that nobody committed, or answer unlike
  PostgreSQL. Open an issue with the shortest SQL that shows it. An agent can look for one with
  [this task](PROMPTS.md#10-find-a-wrong-answer).
- **Plant a bug that the tests miss.** Each part of the engine has a `faults.json` with small mistakes, each with
  a name. A mistake that no test notices is a hole in our tests, and we want it.
- **Question a claim.** [proofs/README.md](proofs/README.md) has all of them. Does one say more than its theorem?
- **Add something.** [PROMPTS.md](PROMPTS.md) has ten pieces of useful size, ready to give to an agent.
- **Tell us where you got stuck**, in the documents, the install or the site. That is a bug too.

## Get going

For `./check` you need Rust 1.89 or later with rustfmt and Clippy, plus Python 3.10 or later. If you use rustup, run
`rustup component add rustfmt clippy` to install both tools. The SQL checks need PostgreSQL 19.

Run `python3 tests/corpus.py --live --compare tests/corpus19.json` for the full comparison.
Each file runs in its own session on both servers. Unsupported statements still count.
Use `python3 tests/corpus.py --live window` to inspect one file. Omit `--live` to reproduce the
historical score against the PostgreSQL 17.11 transcripts. The separate diagnostic pass skips
refused statements so an earlier refusal doesn't hide a wrong answer.

A daily workflow checks the [stable release list](https://www.postgresql.org/versions.json).
When the release changes, the check fails. Run both comparisons, review every changed answer
and update the reference in a tested change. Keep older results under their original version.

```sh
git clone https://github.com/reachjalil/lemmadb
cd lemmadb
./check
```

`./check` says what is missing, what failed and why. [AGENTS.md](AGENTS.md) has the map of the source and the
rules, for people as much as for agents. [skills/](skills) shows the usual changes step by step.

A small fix needs no question first. For a new statement, a new type or anything in `engine/`, please open an
issue, so that two people don't write the same thing. [ROADMAP.md](ROADMAP.md) says what is planned and what
isn't.

## How a change is judged

| Question | Who answers it |
|---|---|
| Does it build, without a warning, and do the tests pass? | `./check` |
| Does it answer as PostgreSQL does? | `./check postgres`, with PostgreSQL 19 beside it |
| Do the tests notice when the engine is wrong? | `./check bugs` plants over 200 bugs, and all have to be caught |
| Do the theorems about the design still hold? | `./check proofs`, with a proof checker |
| Does the engine's code still keep its contracts? | The Rattle compiler. GitHub's machine asks it about each pull request that changes `engine/`, in the workflow `rattle` |
| Is it worth having, and can the next reader follow it? | A person who reads it |

Run the checks for your change on your own machine. If you can't run one, say so when you send the change, since CI
runs the same commands. A check that fails is never made to pass by weakening it: a test, a contract or a planted
bug changes only if it was wrong itself, and the change says why.

## Preview the site

The demos run Rust in the browser. With rustup, Node.js 22.23.4 or later and npm 9.6.5 or later, start at the
repository root:

```sh
rustup target add wasm32-unknown-unknown
cd site
npm ci
npm run build
npm run preview
```

Open the local address that the preview prints. On `/play`, run all six steps and check that the balances after
recovery are 70 and 30.

## What makes a change easy to take

- It does one thing, and a test fails without it.
- It is short. LemmaDB is small on purpose, so a feature has to be worth its lines.
- What is hard to do right is refused with a clear error. An answer that is nearly right is worse than none.
- Its message says what changed and why, in plain words.

## If an agent wrote it

Say so if you like. It makes no difference to the checks. But you send it, so you have read all of it, you can
say why it is right, and you will answer questions about it. If there is a part that you couldn't judge
yourself, name it in the pull request, and somebody will look there first.

By sending a change you agree that it is under the [Apache License 2.0](LICENSE), like the rest. Everyone here
follows the [code of conduct](CODE_OF_CONDUCT.md). A security problem goes [another way](SECURITY.md).
