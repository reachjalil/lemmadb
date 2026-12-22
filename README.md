# LemmaDB

A very small PostgreSQL-style database core whose design is checked by machine.

**Research preview.** Don't keep important data in it. The first release is being built in
this repository right now, and this page will say what works once it does.

- `engine/` is the core in [Rattle](https://github.com/anthropics/rattle), with a contract
  for every function and the theorems about them.
- `crates/` is the same engine as Rust, so that `cargo build` works on a Mac or on Linux.

LemmaDB isn't affiliated with PostgreSQL or Anthropic. Apache-2.0.
