---
title: Install
description: Get LemmaDB as one file or as a container, or build it from its source, and see that it works.
part: Start
order: 1
---

LemmaDB is one file of less than 4 MB that needs nothing beside it. It runs on Linux and on a Mac, and on Windows only inside WSL.

## Get the file

These two lines find out which machine you have, and get the file for it:

```sh
cpu=$(uname -m | sed s/arm64/aarch64/) system=$(uname | sed 's/Linux/unknown-linux-musl/; s/Darwin/apple-darwin/')
curl -fsSL https://github.com/reachjalil/lemmadb/releases/download/v{{version}}/lemmadb-{{version}}-$cpu-$system.tar.gz | tar -xz
```

They make a folder that begins with `lemmadb-{{version}}`, and `lemmadb` in it is the whole program. Put it where your shell looks for programs. A new Mac can lack that folder, so the first line makes it:

```sh
sudo mkdir -p /usr/local/bin
sudo install lemmadb-{{version}}-$cpu-$system/lemmadb /usr/local/bin/
```

**On Linux there is a faster file too**, above all if many clients ask at once: [how much](/benchmarks#musl). The one above runs on every Linux. The other one uses the C library of the computer, glibc, and needs version 2.34 or later. Debian 12, Ubuntu 22.04, Fedora 35 and RHEL 9 have that, and so has all that came after them. To get it, write `gnu` in place of `musl` in the first line.

GitHub's machines built them from the source that has the tag `v{{version}}`. [The release](https://github.com/reachjalil/lemmadb/releases/tag/v{{version}}) has the checksums of all files in `SHA256SUMS`.

## Or a container

With Docker, OrbStack or Colima, this opens LemmaDB's shell. The database is in the volume `lemmadb`:

```sh
docker run --rm -it --init -v lemmadb:/data ghcr.io/reachjalil/lemmadb
```

This starts the server instead, for programs on your machine only:

```sh
docker run -d --name lemmadb -p 127.0.0.1:5432:5432 -v lemmadb:/data ghcr.io/reachjalil/lemmadb serve /data --listen 0.0.0.0:5432 --anyone
```

[`docs/run.md`](https://github.com/reachjalil/lemmadb/blob/main/docs/run.md) says more about containers.

## Or build it from its source

You need `git`, Rust 1.89 or later, and a C compiler, which Rust uses to put programs together. [rustup.rs](https://rustup.rs) installs Rust. On a Mac, `xcode-select --install` gets a C compiler, and on Debian or Ubuntu it is the package `gcc`. LemmaDB uses no packages of others, so nothing else is fetched.

```sh
cargo install --locked --git https://github.com/reachjalil/lemmadb lemmadb
```

That builds the newest source and puts the program where cargo keeps programs, which is `~/.cargo/bin` unless you changed it. In a copy of the repository, `cargo build --release` makes `target/release/lemmadb`.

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

A later version of LemmaDB [opens the folder of an earlier one](/docs/crash#a-log-from-an-older-version). An earlier version can also go on with the folder of a later one, but [it refuses what it doesn't know](/docs/crash#a-log-from-a-newer-version), which can be one table or the whole log, and leaves that as it is. There is one exception: 0.1.0 and 0.2.0 say nothing about [several databases](/docs/connect#several-databases) in one folder, and give the first one to every name. All of this is a research preview, so copy the folder before you change the version, and keep a way to make your data again.
