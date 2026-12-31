# Run LemmaDB

LemmaDB is a research preview. Don't keep anything in it that you can't lose.

## In a container, on a Mac or on Linux

You need a container runtime and nothing else. On a Mac that is Docker Desktop, OrbStack or Colima.

```sh
docker run --rm -it --init -v lemmadb:/data ghcr.io/reachjalil/lemmadb
```

That gets a container with one program of less than 4 MB, the rules of all time zones, a license and notices, and opens a
SQL shell. With many clients at once [a file for Linux with `gnu` in its name](https://lemmadb.com/docs/install) is faster than the
container, since it uses the C library of the computer:

```text
CREATE TABLE account (name text PRIMARY KEY, balance int NOT NULL CHECK (balance >= 0));
INSERT INTO account VALUES ('Ada', 100), ('Bo', 0);
SELECT * FROM account ORDER BY name;
```

`\d` lists the tables, `\?` everything else that starts with a backslash, and `\q` leaves. Run the same command
again, and the accounts are still there. They are in the volume `lemmadb`, not in the container.

### psql and drivers

```sh
docker run -d --name lemmadb -p 127.0.0.1:5432:5432 -v lemmadb:/data ghcr.io/reachjalil/lemmadb serve /data --listen 0.0.0.0:5432 --anyone
psql postgresql://postgres@127.0.0.1:5432/lemmadb
```

The first line starts a server, and the second connects to it, as any program on your computer can. Keep `127.0.0.1:`
before the port to leave out other machines. For [passwords](../SECURITY.md#local-passwords), run the server on
a loopback address with `--password-file users --login-roles`. Include `postgres` in the password file.
Use that account to create login roles. For other users, `ALTER ROLE ... PASSWORD` overrides the
file in that database at commit. Use a trusted local connection because SQL travels in plain text.

The first client that uses a table gives the database its name, here `lemmadb`. From then on
[each other name is another database](https://lemmadb.com/docs/connect#several-databases).

If a PostgreSQL already runs on your computer, it has this port. Then Docker says that the port is taken, or `psql` reaches the
other PostgreSQL, which may say `role "postgres" does not exist`. Remove the container with `docker rm -f lemmadb`, and start it
again with `-p 127.0.0.1:5433:5432` and with `5433` in the address.

If you have no `psql`, use the one of PostgreSQL's own container:

```sh
docker run --rm -it --network container:lemmadb postgres:18-alpine psql --host 127.0.0.1 --username postgres lemmadb
```

One program at a time can have the database open. Stop the server with `docker rm -f lemmadb` before you use the shell.
If you keep the database in a folder of your Mac instead of a volume, never open it from the Mac and from a container
at the same time. Neither sees that the other has it open, and commits can be lost.

On Linux, a folder in place of the volume needs `--user $(id -u):$(id -g)` before the name of the image. The program in the
container has a user of its own, and without that it says `Permission denied`.

### Kill it

There is no clean way to stop LemmaDB. Stopping it is a crash, and starting it is the recovery from one. So try it in
the middle of your work:

```sh
docker kill lemmadb
docker start lemmadb
```

A transaction that was open is gone, and every commit that somebody was told of is there. To throw the database away as
well, run `docker rm -f lemmadb` and `docker volume rm lemmadb`.

### From your copy of the source

`compose.yaml` builds the same container from the source beside it. The first run also downloads a Rust compiler, and takes a
few minutes.

```sh
docker compose run --rm shell
docker compose up -d
docker compose run --rm psql
```

That is a shell, a server and `psql` beside it. `docker compose down` stops the server, `docker compose build` builds LemmaDB
again after a change, and `docker compose down --volumes` throws the database away. For another port than 5432, start the
server with `LEMMADB_PORT=5433 docker compose up -d`.

## From source

With Rust 1.89 or later, on a Mac or on Linux:

```sh
cargo run --release -- my-data
cargo run --release -- serve my-data
```

The first line opens the shell, on a new folder. The second starts the server, at `127.0.0.1:5432`. There are no packages to
fetch. It doesn't run on Windows, except inside WSL.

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
fails if one is refused, assumed or left open. On Linux, AnTT's second kernel then reads every finished proof again. It is a
program of its own, `antt-core`, and it takes less than a second. That says the theorems about the design hold. Whether the
code follows the design is the next question.

`ANTT=path/to/checker RATTLE=path/to/rattle engine/tools/lemmas.sh --report FILE` does the same with a checker that you
have built yourself. The file should end with `"verdict": "accepted"`.

## Check the code

The Rattle compiler proves that the engine's code keeps its contracts. GitHub's machine asks it after each change to the
engine. [Each run](https://github.com/reachjalil/lemmadb/actions/workflows/rattle.yml) has a summary, and all that the compiler
printed as a file. To ask it yourself, you need x86-64 Linux with AVX2, 16 GB of memory, Python, and `bazel` from
[Bazelisk](https://bazel.build/install/bazelisk):

```sh
engine/tools/setup-compiler.sh
RATTLE=.local/rattle python3 proofs/record.py rattle
```

The first command gets Rattle's source and its compiler into `.local/rattle`. The second takes a quarter of an hour on four
cores. Nearly all of that goes into Rattle's own logic and library, once, and two to four minutes into the engine.
`proofs/results/rattle.json` then has the verdict on each part of the engine, the compiler's checksum and our script's summary.
All eight should be accepted, with no goal left open, and so should [the whole program](../engine/DESIGN.md#one-whole-program)
that links them. Add `--logs target/logs` to keep all that the compiler prints.
[The README](../README.md#what-is-proved-and-what-isnt) says what such a verdict covers, and what it doesn't.

AnTT checks the compiler's proofs, and it has a second kernel. You can have that one read them again:

```sh
engine/tools/setup-checker.sh
RATTLE=.local/rattle python3 proofs/record.py rattle-again
```

The first command builds AnTT and the program that runs its second kernel, once. The other one takes ten minutes and 6 GB of
memory. It gives the kernel each finished proof about the whole program and the crates that it links, and about Rattle's own
logic and library: 1.4 million definitions and steps. It passes if the kernel accepts them all, and if the verdict rests on no
axiom and names the contract of `main`. What this contract says in the words of Rattle's logic is in
[`Guarantee.antt`](../engine/lemma_restart/proofs/Guarantee.antt). The kernel doesn't look at the code that the verdict is
about. That this is the code of the program is the compiler's word.

**Look for a counterexample.** That program takes any bytes for a list of calls to the engine, and ends with status 1 if the
database shows other rows or gives other answers after a restart in between. The compiler has proved that this never happens.
You can try it on the very program that has the verdict:

```sh
python3 engine/tools/verify.py --rattle .local/rattle --out target/verify --only goals proof
head -c 30000 /dev/urandom | target/verify/lemma_restart; echo $?
```

Each restart looks at everything again, so a million random bytes take two minutes. A million zeros begin 125,000
transactions that never end, which takes more than 15 GB of memory.

**Whose compiler is that?** Rattle's authors publish the source and no program. So the script gets
[a build of ours](https://github.com/reachjalil/lemmadb/releases/tag/rattle-3237c149), made with their own script from the commit
`3237c1496bb7566637d2bacf51c67d8c984d4e56`, and compares its checksum. If you'd rather trust your own, build it, which takes four
to six hours on 12 cores with 32 GB of memory by their account, and name it:

```sh
git clone https://github.com/anthropics/rattle && cd rattle
git checkout 3237c1496bb7566637d2bacf51c67d8c984d4e56
(cd antt && rustup target add x86_64-unknown-linux-musl) && rattle/bootstrap.sh
cd ../lemmadb && RATTLE_COMPILER=../rattle/rattle/build/rattle engine/tools/setup-compiler.sh
```

To see whether the compiler would notice a mistake, let it judge the engine with more than 300 planted bugs, one at a time. It has
to refuse every one. After the check above, this takes thirty to forty-five minutes on four cores:

```sh
RATTLE=.local/rattle python3 proofs/record.py rattle-faults
```
