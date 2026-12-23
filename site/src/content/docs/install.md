---
title: Install
description: Build LemmaDB from its source on a Mac or on Linux, and see that it works.
part: Start
order: 1
---

There is no release to download yet, so you build LemmaDB from its source.

## What you need

- A Mac or Linux. It doesn't run on Windows.
- `git`, and Rust 1.89 or later. [rustup.rs](https://rustup.rs) installs Rust, and `cargo --version` says which one you have.
- A C compiler, which Rust uses to put programs together. On a Mac, `xcode-select --install` gets one. On Debian or Ubuntu it is the package `gcc`.

LemmaDB uses no packages of others, so the build fetches nothing.

## Build it

```console
$ git clone https://github.com/reachjalil/lemmadb
$ cd lemmadb
$ cargo install --path crates/lemmadb
```

That builds the program `lemmadb` and puts it where cargo keeps programs, which is `~/.cargo/bin` unless you changed it. It is a single file and needs nothing beside it.

To build it without installing it, run `cargo build --release`. Then it is in `target/release/lemmadb`.

If you would rather not install Rust, the repository also has what Docker needs. `docker compose run --rm shell` builds LemmaDB in a container and opens its shell, and [`docs/run.md`](https://github.com/reachjalil/lemmadb/blob/main/docs/run.md) has the other commands.

## See that it works

```console run
$ lemmadb --version
lemmadb {{version}}
$ lemmadb first -c "SELECT 6 * 7 AS answer"
This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.
 answer
--------
     42
(1 row)
$ ls -1 first
lock
log
```

The folder `first` is the database, and `log` in it has the data. To get rid of a database, stop the program that has it open, and delete the folder.

LemmaDB is a research preview, and nobody promises yet that a later version can read the folder of an earlier one. An earlier version [refuses the log of a later one](/docs/crash#a-log-from-a-newer-version) if there is something in it that it doesn't know. So copy the folder before you change the version, and keep a way to make your data again.
