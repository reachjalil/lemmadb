/**
 * The databases in Rattle that we know of, and LemmaDB, as each one was at the commit below.
 *
 * A link such as [words](stele/README.md#L6) leads to that file of the repository "stele", at its commit.
 * If you change an entry, read the project again, put its newer commit here, and look at every link of the entry.
 *
 * {{statements passed}} is the newest count, as in the documentation, so its link leads to main and not to a commit.
 */

/** The days on which we read the others */
export const read = '22 and 23 December 2026';

/** Each repository by its name: who owns it, the commit that we read, and the day of that commit in UTC */
export const repositories: Record<string, [owner: string, commit: string, date: string]> = {
  JomoDB_rattle: ['ryogrid', '2ac3b59d2cb3ecfafdc5c4ca97f1041926a48556', '2026-12-22'],
  'mpedb-rattle': ['punnerud', 'd1befd2aa72b1808217aa2731ba367f3a1752790', '2026-12-20'],
  'rattle-wal': ['PraxisGrove', '43ec30ab9fd3e8312b605bb4145f2b6f36506b7f', '2026-12-21'],
  'rattle-kv': ['PraxisGrove', 'ee9be54decbee28c0c82f63049b663887f56a13a', '2026-12-21'],
  'rattle-raft': ['PraxisGrove', 'e9d3f17a24355cee772c0168453068aeffed73f4', '2026-12-21'],
  'rattle-sqlite': ['PraxisGrove', '68986ea2205b27156f23424ca49c116668d9d2ed', '2026-12-21'],
  'rattle-ci': ['PraxisGrove', '21288443fb420d0492f27a93c303f77c5fdf53e8', '2026-12-21'],
  qedb: ['relationalproof', '2e2aa3a660f4fa4ae7433b183e323bdaec0e6f79', '2026-12-20'],
  rattledb: ['Dampish0', '29d4534f16ab879559067fb2c8a058ff01ed16e8', '2026-12-21'],
  RattleSQL: ['RattleSQL', '8a1d103fcac9eb2c62dc5b6c5c775155bc94018c056f682395896d306a3fd85f', '2026-12-23'],
  stele: ['larsgart', '18252ac91425022b9b96502a13e9e895adc9bc3f', '2026-12-23'],
  lemmadb: ['reachjalil', '8c512304bbcfd99f668d8efc6f1004e541da77d3', '2026-12-23'],
  rattle: ['anthropics', '3237c1496bb7566637d2bacf51c67d8c984d4e56', '2026-12-17'],
};

export interface Project {
  name: string;
  /** Its repositories, by their names */
  from: string[];
  /** The overview says in a few words what it is, and what its proofs are about. */
  short: string;
  about: string;
  what: string;
  /** What each word means stands on the page. */
  proved: Partial<Record<'Memory safe' | 'Code' | 'Design' | 'Log', string>>;
  tested: string;
  /** What stands out, and whom it suits */
  ahead: string;
  license: string;
}

/** In alphabetical order, and ours at the end */
export const projects: Project[] = [
  {
    name: 'JomoDB_rattle',
    from: ['JomoDB_rattle'],
    short: 'An embedded key-value store with transactions',
    about: 'Memory safety, all contracts in its code, and recovery in a model',
    what: `An embedded key-value store with transactions and threads, [as a library and a command line](JomoDB_rattle/README.md#L120-L123)
      for [x86-64 Linux](JomoDB_rattle/README.md#L519). It is [a port from C++ that can share its files](JomoDB_rattle/README.md#L69-L73).`,
    proved: {
      'Memory safe': `The library and the command line [build with proofs on](JomoDB_rattle/README.md#L120-L123).`,
      Code: `[All contracts of the library and the command line](JomoDB_rattle/README.md#L161-L163). Among them:
        [a commit that wrote something and succeeds has synced the log up to its end](JomoDB_rattle/crates/jomodb/src/tx.rt#L2487-L2510),
        though [not that the right bytes were written](JomoDB_rattle/README.md#L150-L159), and
        [a read gives what was committed or the transaction's own](JomoDB_rattle/docs/VERIFICATION.md#L222-L243), with limits that it states.`,
      Design: '[Recovery and rollback, over a model](JomoDB_rattle/PROOF_ABSTRACT.md#L593-L598).',
      Log: `[It is in the repository](JomoDB_rattle/docs/verification-build-output.txt#L1-L154), made with the code of this commit, as it says
        itself. It shows the accepted build, and reports
        [that a false claim about the locks was refused](JomoDB_rattle/docs/verification-build-output.txt#L56-L59).`,
    },
    tested: '[That a commit survives a crash](JomoDB_rattle/PROOF_ABSTRACT.md#L599-L605), with killed programs and torn pages.',
    ahead: `It publishes the log of an accepted build, and its contracts reach down to
      [the shape of each system call](JomoDB_rattle/README.md#L129-L159). It has threads that work side by side and
      [a buffer pool](JomoDB_rattle/README.md#L7-L13), where LemmaDB keeps all rows in memory. Its contracts make threads take the internal
      locks in a fixed order, and from that it concludes, [under conditions that it lists](JomoDB_rattle/PROOF_ABSTRACT.md#L613-L631), that
      these locks can't end in a deadlock. Its page on
      [what the proofs found and what they don't show](JomoDB_rattle/PROOF_ABSTRACT.md#L524-L645) is one that we would like to match. As in the
      C++ version, [its log is never shortened](JomoDB_rattle/README.md#L487-L491). It suits people who want an embedded key-value store in
      Rattle, or who share files with the C++ version.`,
    license: '[MIT](JomoDB_rattle/LICENSE)',
  },
  {
    name: 'mpedb-rattle',
    from: ['mpedb-rattle'],
    short: 'A plan to write parts of a database in Rattle',
    about: 'A key format, in an experiment, and a lock, in a model',
    what: `A plan to write parts of mpedb, a database in Rust, in Rattle. [Nothing is ported yet](mpedb-rattle/README.md#L13-L24). There are studies,
      experiments and [patches in plain Rust](mpedb-rattle/README.md#L28-L35).`,
    proved: {
      Code: `In an experiment, [the parts of a key format that have a fixed width](mpedb-rattle/docs/FFIC1.md#L21-L53), on both sides of the
        border between Rattle and Rust: with Rattle's checker on one side, and on the other with Kani, within bounds.
        [How the two join is argued on paper](mpedb-rattle/docs/FFIC1.md#L63-L69).`,
      Design: '[That a writer lock lets one process in at a time](mpedb-rattle/wlock1/lean/WLock/Proof.lean#L527-L532), in Lean.',
      Log: 'We found none.',
    },
    tested: `[The rest of the lock, within bounds](mpedb-rattle/README.md#L42-L43), and
      [119.5 million cases of the key format](mpedb-rattle/docs/FFIC1.md#L54-L56) against mpedb's own Rust.`,
    ahead: `It looks with care at the border between Rattle and Rust: [what one call costs](mpedb-rattle/docs/BENCH0.md#L14-L24), and
      [which checker notices which planted mistake](mpedb-rattle/docs/FFIC1.md#L515-L527). For now it advises
      [to port nothing to a hot path](mpedb-rattle/docs/BENCH0.md#L40-L44). It suits owners of a database in Rust who think about moving a part
      of it.`,
    license: '[Not decided yet](mpedb-rattle/README.md#L100-L103)',
  },
  {
    name: 'PraxisGrove',
    from: ['rattle-wal', 'rattle-kv', 'rattle-raft', 'rattle-sqlite', 'rattle-ci'],
    short: 'Four libraries: a log, a key-value store, Raft and SQLite’s file format',
    about: 'Natural numbers. The theorems don’t mention the code',
    what: `Four libraries of 298 to 811 lines: [a log](rattle-wal/src/lib.rt), [a key-value store on top of it](rattle-kv/src/lib.rt),
      [Raft without a network or a disk](rattle-raft/src/lib.rt), and [SQLite's file format, as bytes in memory](rattle-sqlite/src/lib.rt).
      A fifth repository has the checks that they share.`,
    proved: {
      Code: 'There is no proof about it: [the build turns proofs off](rattle-wal/BUILD.bazel#L5-L10), in all four.',
      Design: 'Each has [four short theorems](rattle-wal/formal/src/Lib.antt#L7-L29) about natural numbers, which don’t mention the code.',
      Log: `Each has a public run at its commit below that succeeded: [rattle-wal](https://github.com/PraxisGrove/rattle-wal/actions/runs/50880856611),
        [rattle-kv](https://github.com/PraxisGrove/rattle-kv/actions/runs/50880884141),
        [rattle-raft](https://github.com/PraxisGrove/rattle-raft/actions/runs/50880824892) and
        [rattle-sqlite](https://github.com/PraxisGrove/rattle-sqlite/actions/runs/50880840491). It checks the theorems
        [with both of AnTT's kernels](rattle-ci/verify/action.yml#L61-L82).`,
    },
    tested: `Each has one test, [such as this one](rattle-wal/src/lib.rt#L268-L297). The public runs try it on
      [the code turned into Rust](rattle-ci/verify/scripts/build_and_test.py#L141), and LemmaDB's tests work that way, too. The READMEs speak of
      [crash safety](rattle-wal/README.md#L3) and [the safety of Raft](rattle-raft/README.md#L8). Besides the code and these tests we found
      nothing that shows it.`,
    ahead: `They are short parts to build on. rattle-wal
      [refuses to open when a whole record in the middle has a wrong checksum, and cuts off just what looks like a torn end](rattle-wal/src/lib.rt#L122-L174),
      where LemmaDB
      [in most cases cuts the log there, keeps the rest in a file and says how many whole commits stand behind the damage](lemmadb/site/src/content/docs/crash.md#L77-L90).
      They had their theorems read by [the checker's second kernel](rattle-ci/verify/action.yml#L80-L81) before we did. They suit people who
      want to read a log or Raft in one sitting.`,
    license: '[Apache-2.0, as a short notice](rattle-wal/LICENSE)',
  },
  {
    name: 'QEDB',
    from: ['qedb'],
    short: 'An SQL database for one table',
    about: 'Memory safety, and 31 functions of its code',
    what: `An SQL database for [one table with two columns of whole numbers](qedb/README.md#L9-L12), with its tree in memory and a log on disk, for
      x86-64 Linux. Its README says [alpha](qedb/README.md#L9).`,
    proved: {
      'Memory safe': '[The program builds with proofs on](qedb/BUILD.bazel#L3-L12).',
      Code: `[31 functions](qedb/src/layout.rt) for page layouts, key versions, places in the log and more, such as
        [where recovery ends](qedb/src/layout.rt#L155-L177). [25 planted mistakes](qedb/check_proof.py#L28-L91) have to be refused.
        [The whole tree, SQL and recovery from end to end](qedb/docs/verification.md#L25-L26) are outside the proofs.`,
      Log: 'We found none.',
    },
    tested: `[71 of 71 cases](qedb/README.md#L108-L112) give the same as SQLite, and there are tests with
      [short writes, failed syncs and killed servers](qedb/docs/verification.md#L45-L74).
      [Whether it is safe at a power loss is open](qedb/README.md#L90-L93).`,
    ahead: `It has contracts on code that runs, [a serializable mode](qedb/docs/sessions.md#L161-L181), and measurements that tell of losses too: in
      [this one](qedb/results/sustained.md#L3-L10) its median is 2.4 percent below that of SQLite with batched updates, and the ranges of the two
      overlap. It suits people who study how transactions can share a flush.`,
    license: 'We found no license file.',
  },
  {
    name: 'rattleDB',
    from: ['rattledb'],
    short: 'A server with PostgreSQL’s protocol and much of its SQL',
    about: 'Memory safety of the whole program, as its README says',
    what: `A server with PostgreSQL's protocol that takes [much more of its SQL](rattledb/README.md#L61-L76) than LemmaDB, with
      [a download for x86-64 Linux](rattledb/README.md#L34-L52). By its README it
      [shares no code with PostgreSQL](rattledb/README.md#L29) and is [alpha software](rattledb/README.md#L31-L32).`,
    proved: {
      'Memory safe': `[Their README says](rattledb/README.md#L113-L117) that each release build is proved free of undefined behavior, and no build
        file turns proofs off.`,
      Code: 'Contracts about pages, visibility and trees are [planned](rattledb/README.md#L130).',
      Log: 'We found none.',
    },
    tested: `[3,882 of 3,919 statements](rattledb/docs/compat.md#L3-L17) give the same as in PostgreSQL 17, from
      [a selection of their own](rattledb/README.md#L89), and so do [195 of 195 concurrent schedules](rattledb/README.md#L82-L87). At an earlier
      milestone, [each acknowledged commit survived 100 kills](rattledb/docs/milestones/M2.md#L3-L8).`,
    ahead: `It is far ahead of LemmaDB in what it can do. Window functions, common table expressions, numeric, JSON, savepoints, SERIALIZABLE, passwords and
      replication [are there on its main branch](rattledb/README.md#L61-L76), and its tables live in
      [pages on disk](rattledb/docs/storage.md#L7-L27). It also publishes
      [a score with the number of misses in each area](rattledb/docs/compat.md#L10-L17). Of the same statements
      [LemmaDB gets {{statements passed}} right](https://github.com/reachjalil/lemmadb/blob/main/proofs/results/corpus.json). It suits
      people who know PostgreSQL and want to see how much of it a Rattle program can do today, with data that they can lose.`,
    license: '[Apache-2.0](rattledb/LICENSE)',
  },
  {
    name: 'RattleSQL',
    from: ['RattleSQL'],
    short: 'A reader for SQLite’s files that answers SELECT',
    about: 'Memory safety of its command line, some of its code, and crashes in a model',
    what: `It answers SELECT on closed SQLite files, with [a download for x86-64 Linux](RattleSQL/docs/release.md#L3-L26) and
      [a preview of drivers for C, Python and Node.js](RattleSQL/docs/release.md#L4-L7).
      [What is released reads and doesn't write](RattleSQL/README.md#L5-L8). [A writer](RattleSQL/docs/transactions.md#L57-L64) is there as an
      experiment, for files that one can throw away.`,
    proved: {
      'Memory safe': `The command line [builds with proofs on](RattleSQL/BUILD.bazel#L5-L17), and the drivers
        [without](RattleSQL/bindings/BUILD.bazel#L4-L8).`,
      Code: `[The decoder of SQLite's numbers of variable length, for each input](RattleSQL/wire/src/lib.rt#L191-L200), and
        [selected storage contracts](RattleSQL/docs/release.md#L151-L154).`,
      Design: `[What a crash leaves under a rollback journal, in a model](RattleSQL/docs/transactions.md#L280-L312) that takes a correct sync and
        replay as given.`,
      Log: `[The run that built version 0.2.0](https://github.com/RattleSQL/RattleSQL/actions/runs/50695890716) succeeded in public.
        [By its workflow, as it is at the commit below](RattleSQL/.github/workflows/stage.yml#L40-L49), such a run checks the proofs, and that they
        refuse [ten planted mistakes](RattleSQL/tools/mutation.py#L165-L187).`,
    },
    tested: `[The SQL engine, locks, recovery and the drivers](RattleSQL/docs/release.md#L151-L154).
      [A public run at the commit below](https://github.com/RattleSQL/RattleSQL/actions/runs/51206000542) compared the reader with SQLite and succeeded.
      Of 358 reads in a set from Turso, [all give SQLite's rows on the development branch](RattleSQL/docs/dialect.md#L7-L9), three of them in
      another order, and [339 did in version 0.2.0](RattleSQL/docs/release.md#L30-L35).`,
    ahead: `It has proved code, [public builds, downloads with checksums](RattleSQL/docs/release.md#L9-L51), and
      [kinds of SELECT](RattleSQL/docs/release.md#L19-L22) that LemmaDB refuses, such as common table expressions and window functions. It works on
      files that people already have. It suits people with a closed SQLite file that they trust and a question about it.`,
    license: '[MIT](RattleSQL/LICENSE)',
  },
  {
    name: 'Stele',
    from: ['stele'],
    short: 'A key-value store in one file',
    about: 'Its code, down to the calls that change the file, on a modelled disk',
    what: `A key-value store in one file, as a library and a command line for x86-64 Linux, with [limits](stele/README.md#L55-L59) such as one
      program at a time. Its README calls it [research](stele/README.md#L6).`,
    proved: {
      Code: `[The tree, the page format, the store, the commit and the calls to the file](stele/README.md#L61-L71), and as an example
        [a whole transaction](stele/examples/rename/src/lib.rt#L9-L36). Whenever a crash comes,
        [the file holds the old state or the new one](stele/commit/src/lib.rt#L52-L75), on a disk that
        [may keep any part of what wasn't synced](stele/commit/specs/Disk.antt#L11-L24), under
        [assumptions that it lists](stele/README.md#L81-L88). These parts are libraries.
        [The command line is built without proofs](stele/cli/BUILD.bazel#L3-L11), and
        [the code that opens the file runs them outside the theorem](stele/README.md#L83-L88), as the README says itself.`,
      Log: 'We found none.',
    },
    tested: `[Opening the file, its lock and the command line](stele/README.md#L72-L73), and [30,000 random histories](stele/check.sh#L10-L13) on
      [a simulated disk](stele/store/torture/src/sim.rs#L52-L97).`,
    ahead: `It is ahead where LemmaDB wants to go. Its proofs are about the code that changes the file, on a disk that may keep any mix of the bytes
      that weren't synced. LemmaDB's proofs are about [its engine, and not about the code that writes its file](lemmadb/proofs/README.md#L245). An
      early experiment of Stele is [a tiny program proved down to its system calls](stele/README.md#L93), with the contract that
      [the new value is durable if it ends with 0](stele/spikes/d0/program/src/main.rt#L62-L71). Beside it are
      [four wrong orders of system calls that the theorem refuses](stele/spikes/d0/program/proofs/Refutations.antt#L67-L205). [Typed records
      with indexes are next](stele/README.md#L97), and
      [reading, adding, changing and removing a record by its primary key is proved already](stele/README.md#L70). It suits people who want to
      read a commit with its proof, and experiments with small keys and values.`,
    license: '[Apache-2.0](stele/LICENSE)',
  },
  {
    name: 'LemmaDB',
    from: ['lemmadb'],
    short: 'Ours: a small server and library with PostgreSQL’s protocol',
    about: 'The code and the design of its engine, and not the code around it',
    what: `[A small server and library for Linux and Mac](lemmadb/docs/run.md#L79-L93) with PostgreSQL's protocol and
      [a part of its SQL](lemmadb/README.md#L67-L71), and [without passwords or TLS](lemmadb/proofs/README.md#L236). What runs is plain Rust:
      [a script takes the contracts out of the engine's source](lemmadb/README.md#L165-L166), and Rust's compiler builds what is left, with the SQL,
      the files and the network around it. [All data has to fit in memory](lemmadb/proofs/README.md#L225). It is
      [a research preview](lemmadb/README.md#L44).`,
    proved: {
      Code: `[The eight libraries of the engine](lemmadb/proofs/README.md#L18), against their contracts and with no goal left open, and
        [a whole program that links them](lemmadb/engine/DESIGN.md#L91-L133). It runs any list of calls in memory and starts again from the log in
        between. [By its contract](lemmadb/engine/lemma_restart/src/main.rt#L260-L267), a restart that passes has kept the tables, rows and answers
        that a new transaction gets. [If the program ends, its status is 0](lemmadb/proofs/README.md#L176), which by its source means that each
        restart passed. [SQL, sessions, files and the network](lemmadb/proofs/README.md#L245) are outside the proofs, and so is
        [the disk itself](lemmadb/proofs/README.md#L251).
        [The program that people run](lemmadb/proofs/README.md#L246) is built from the same source without its contracts, and that step is tested.`,
      Design: `[47 claims](lemmadb/proofs/README.md#L13), among them some about row and key formats, snapshots, indexes, query plans and
        [recovery from a log that lost its end](lemmadb/proofs/README.md#L178-L180). One is about
        [what a crash can't take back](lemmadb/proofs/README.md#L216), on a small model of a disk. No proof ties the code to that model.`,
      Log: `For the code there is [a public run](https://github.com/reachjalil/lemmadb/actions/runs/51262512952) of the same sources. It accepted all
        eight and that program, and refused them with [each of 279 planted bugs](lemmadb/proofs/results/rattle-faults.json). GitHub keeps all that
        the compiler printed there for 90 days, and [our record](lemmadb/proofs/results/rattle.json) has the summary of
        [our own script](lemmadb/engine/tools/verify.py). Rattle's authors publish no program, so
        [the compiler is our own build](lemmadb/docs/run.md#L163-L166) of their source. For the design there is
        [another public run](https://github.com/reachjalil/lemmadb/actions/runs/51266592276) of the same sources, where AnTT accepted every theorem.
        [Its second kernel](lemmadb/docs/run.md#L111-L113) read them again, and
        [all that the compiler had proved about that program](lemmadb/proofs/results/rattle-again.json) too.`,
    },
    tested: `The program that runs. The tests noticed [270 of 270 planted bugs](lemmadb/proofs/results/faults.json).
      [20,515 answers of the engine](lemmadb/proofs/results/postgres.json) and
      [13,631 answers to random SQL](lemmadb/proofs/results/sql-random.json) were those of PostgreSQL 18, and
      [each acknowledged commit survived 500 kills](lemmadb/proofs/results/crashes.json). In a small run each also survived
      [a power cut on a simulated disk](lemmadb/proofs/README.md#L229), which keeps any part of what wasn't flushed.
      [Nobody has cut the power of a real machine yet](lemmadb/site/src/content/docs/crash.md#L59). Of the 3,919 statements that rattleDB's
      authors chose, [{{statements passed}} give the same as in PostgreSQL 17](https://github.com/reachjalil/lemmadb/blob/main/proofs/results/corpus.json),
      and rattleDB has 3,882. Each result names the commit that it is about.`,
    ahead: `Its theorems are about whole histories of transactions, such as [what one reads while others run](lemmadb/proofs/README.md#L96) and
      [what a log that ends inside a commit gives back](lemmadb/proofs/README.md#L178). They speak of the same definitions as the contracts of
      the code. Stele is ahead of it in one thing: its proofs reach the calls that change the file, on a modelled disk. LemmaDB suits people who
      want to read a small transaction engine beside its statements, and to try SQL with data that they can lose.`,
    license: '[Apache-2.0](lemmadb/LICENSE)',
  },
];
