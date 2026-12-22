# Help with LemmaDB

You don't have to know how to write proofs. The most useful thing you can do is show that we are wrong.

## Good ways to start

- **Break it.** Make the engine lose a committed row, show a row that nobody committed, or stop on a statement that
  it should take. Open an issue with the shortest `./lemma` session that shows it.
- **Plant a bug that the tests miss.** Each part of the engine has a `faults.json` with small mistakes, each with a
  name. A mistake that no test notices is a hole in our tests, and we want it.
- **Question a claim.** [proofs/README.md](proofs/README.md) has all of them. Tell us if one says more than its theorem does.
- **Tell us where you got stuck**, in the docs, the install or the site. That is a bug too.

## Change the engine

The engine is the Rattle in `engine/`. Never edit `crates/lemmadb-core`: a script writes it.

```sh
engine/tools/host.sh lemma_wal             # the tests of one part
python3 engine/tools/faults.py lemma_wal   # do they notice each planted bug? takes minutes
python3 engine/tools/generate.py           # write crates/lemmadb-core again
./lemma demo                               # does it still run?
```

If you change a definition or a theorem in an `.antt` file, [check the theorems](docs/run.md#check-the-theorems) too.
If you can't run the checker, say so in your pull request, and we will.

Then open a pull request. Say what was wrong, how you know that it is right now, and what you didn't check. Keep it to
one thing. Work made with an agent is welcome, as long as you have read it and can answer for it.

## Words we are careful with

"Proved" always says what: the *design*, if the proof checker accepted a theorem about it, or the *code*, if the Rattle
compiler accepted the function. Passing tests are "tested". Numbers in the docs come from a recorded run in
[`proofs/results`](proofs/results).

By contributing you agree that your work is under the [Apache License 2.0](LICENSE). Questions go to
hello@lemmadb.com.
