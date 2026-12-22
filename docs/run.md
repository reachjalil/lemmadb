# Run LemmaDB

LemmaDB is a research preview. Don't keep anything in it that you can't lose.

## In a container, on a Mac or on Linux

You need a container runtime and nothing else. On a Mac that is Docker Desktop, OrbStack or Colima. From the root of
the repository:

```sh
docker compose run --rm shell
```

The first run downloads a Rust compiler and builds LemmaDB with it, which takes a few minutes. Then you have a SQL
shell:

```text
CREATE TABLE account (name text PRIMARY KEY, balance int NOT NULL CHECK (balance >= 0));
INSERT INTO account VALUES ('Ada', 100), ('Bo', 0);
SELECT * FROM account ORDER BY name;
```

`\d` lists the tables, `\?` everything else that starts with a backslash, and `\q` leaves. Run the same command
again, and the accounts are still there. They are in a volume, not in the container. The container holds one program of
less than 2 MB, with its license and its notices.

### psql and drivers

```sh
docker compose up -d
docker compose run --rm psql
```

The first line starts a server at `127.0.0.1:5432`, and the second opens `psql` beside it. A program on your computer
connects with `postgresql://postgres@127.0.0.1:5432/lemmadb`. There are no passwords yet, so the port is open to
your own computer and to nobody else.

If PostgreSQL already runs there, pick another port:

```sh
LEMMADB_PORT=5433 docker compose up -d
```

One program at a time can have the database open. Stop the server with `docker compose down` before you use the shell.

### Kill it

There is no clean way to stop LemmaDB. Stopping it is a crash, and starting it is the recovery from one. So try it in
the middle of your work:

```sh
docker compose kill server
docker compose up -d
```

A transaction that was open is gone, and every commit that somebody was told of is there. To throw the database away as
well, run `docker compose down --volumes`.

## From source

With Rust 1.89 or later, on a Mac or on Linux:

```sh
cargo run --release -- my-data                # the shell, on a new folder
cargo run --release -- serve my-data          # the server, at 127.0.0.1:5432
```

There are no packages to fetch. It doesn't run on Windows, except inside WSL.

`cargo run --release --example crash` stops a program in the middle of a commit and shows what is there afterwards.
`cargo run --release --example share` shows how many commits a second 1, 8 and 64 sessions get when a disk needs 5 ms.
`crates/lemmadb/examples/embed.rs` has LemmaDB inside a program, without a server.

## The engine alone, from its Rattle source

`./lemma demo` builds the engine from the `.rt` files with `rustc`, without SQL and without a disk. It commits a
transfer, crashes in the middle of another, and recovers. `./lemma` gives you a prompt, where `help` lists the calls.
It needs Rust 1.85 and Python 3, or picks a container by itself.

## Check the theorems

```sh
./check proofs
```

The first run gets AnTT, the proof checker in [Rattle's repository](https://github.com/anthropics/rattle), at commit
`3237c1496bb7566637d2bacf51c67d8c984d4e56`, and builds it into `.local/`. That takes Rust, half an hour or more, and
7 GB of memory. On a Mac it applies `engine/tools/antt-mac.patch` first, which lets the checker name its cache there and
changes no rule of the logic. From then on it takes a minute or two. It checks every theorem from an empty cache, and
fails if one is refused, assumed or left open. That says the theorems about the design hold. Whether the code follows the
design is the next question.

`ANTT=path/to/checker RATTLE=path/to/rattle engine/tools/lemmas.sh --report FILE` does the same with a checker that you
have built yourself. The file should end with `"verdict": "accepted"`.

## Check the code

The Rattle compiler proves that the engine's code keeps its contracts. It runs only on x86-64 Linux with AVX2, and it has to
be built first. Rattle's authors say that this takes four to six hours on 12 cores with 32 GB of memory:

```sh
git clone https://github.com/anthropics/rattle && cd rattle
git checkout 3237c1496bb7566637d2bacf51c67d8c984d4e56
(cd antt && rustup target add x86_64-unknown-linux-musl) && rattle/bootstrap.sh
```

Then, in the folder of LemmaDB, with `bazel` from [Bazelisk](https://bazel.build/install/bazelisk):

```sh
RATTLE=path/to/rattle python3 proofs/record.py rattle
```

It takes minutes. `proofs/results/rattle.json` then has the verdict on each part of the engine, the compiler's checksum and what
it said. All eight should be accepted, with no goal left open.

To see whether the compiler would notice a mistake, let it judge the engine with more than 200 planted bugs, one at a time. It has
to refuse every one:

```sh
python3 engine/tools/verify.py --rattle path/to/rattle --out new-folder --only faults
```
