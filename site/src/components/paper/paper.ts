/** What the paper quotes, read from the repository while the site is built. Nothing here is typed in twice. */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { claims, results, source, type Statement, statements, web as link } from '../../lib/results';

export { link };
export const read = (path: string) => readFileSync(join(process.cwd(), '..', path), 'utf8');

// ---- Sections, theorems and references, in their order. Their numbers come from here.

export const sections = [
  { id: 'problem', title: 'The problem' },
  { id: 'design', title: 'The design in one page' },
  { id: 'guarantees', title: 'What is guaranteed' },
  { id: 'method', title: 'How a claim is proved' },
  { id: 'recovery', title: 'Crash recovery' },
  { id: 'keys', title: 'The order of index bytes' },
  { id: 'snapshots', title: 'Which rows a transaction sees' },
  { id: 'queries', title: 'Indexes and plans' },
  { id: 'waiting', title: 'Locks and waiting' },
  { id: 'evaluation', title: 'How the code is tested' },
  { id: 'limits', title: 'Limits' },
  { id: 'related', title: 'Related work' },
];

export const section = (id: string) => numbered(sections, id, 'section');

/** `names` are theorems in proofs/statements.json, and `says` is the line in the table of all theorems. */
export const theorems = [
  { id: 'durable', section: 'recovery', title: 'Restart', names: ['durable', 'same_log'], says: 'A restart from the whole log gives back every committed row and no other.' },
  { id: 'crash', section: 'recovery', title: 'A crash during a commit', names: ['crash'], says: 'If the log ends inside the record of a commit, that commit is gone as a whole. If its record is whole, it is there as a whole.' },
  { id: 'behind', section: 'recovery', title: 'What stands behind the log', names: ['behind', 'zeros_behind'], says: 'Bytes behind the log change nothing, unless they begin with a good record. Zeros never do.' },
  { id: 'cut', section: 'recovery', title: 'A log that ends anywhere', names: ['cut_was_there', 'cut_keeps'], says: 'Wherever the log ends, recovery gives a state that the database was in before, and never a mixture.' },
  { id: 'again', section: 'recovery', title: 'Recovering twice', names: ['recover_again'], says: 'Recovering from the log that a recovery kept gives the very same database.' },
  { id: 'rebuilt', section: 'recovery', title: 'Indexes after a recovery', names: ['indexes_rebuilt'], says: 'After a recovery each index has one entry for each row that a new transaction sees, and no others.' },
  { id: 'byte', section: 'recovery', title: 'One changed byte', names: ['changed_byte', 'damaged_byte', 'changed_header', 'bad_tail'], says: 'A record with one changed byte in its content isn’t taken.' },
  { id: 'heard', section: 'recovery', title: 'What an answer has to wait for', names: ['acknowledged', 'acknowledged_rows'], says: 'In a small model of one file, no crash takes back what an answer said, if the answer waited until the disk had all that it rests on.' },
  { id: 'key', section: 'keys', title: 'Keys sort as rows do', names: ['key_order', 'key_equal', 'key_no_prefix'], says: 'The bytes of an index key sort as the rows do, and two rows have the same key only if they are equal.' },
  { id: 'snapshot', section: 'snapshots', title: 'What a snapshot sees', names: ['never_changes', 'sees_committed', 'sees_nothing_else'], says: 'A snapshot sees what had committed when it was taken and its own transaction’s changes, and nothing else, however much later it is used.' },
  { id: 'repeatable', section: 'snapshots', title: 'Repeatable reads', names: ['repeatable'], says: 'A REPEATABLE READ transaction that only reads gets the same rows each time, whatever others do.' },
  { id: 'dirty', section: 'snapshots', title: 'Nothing uncommitted, and no row twice', names: ['no_dirty_read', 'one_version'], says: 'Every row that a transaction reads was written by itself or by one that has committed, and no snapshot shows two versions of a row.' },
  { id: 'commit', section: 'snapshots', title: 'Only a commit shows', names: ['begin_sees', 'rolled_back'], says: 'Whatever is written or rolled back, new transactions see no change until some transaction commits.' },
  { id: 'vacuum', section: 'snapshots', title: 'Nobody notices the cleaning', names: ['vacuum_unseen', 'vacuum_commits_nothing'], says: 'Removing old versions changes no answer.' },
  { id: 'index', section: 'queries', title: 'An index misses nothing', names: ['index_scan_complete'], says: 'An index finds exactly the rows with a key that reading the whole table finds.' },
  { id: 'query', section: 'queries', title: 'A plan doesn’t change the answer', names: ['query_is', 'query_answers'], says: 'The answer to a query on one table is the same whether it finds a key or a range in an index, stops early or reads the whole table.' },
  { id: 'reads', section: 'queries', title: 'How much a plan reads', names: ['query_reads'], says: 'On a table with one index, no query reads more than the whole table, an eighth of it and 640 more, not counting the search for a place.' },
  { id: 'unique', section: 'queries', title: 'Unique keys', names: ['unique_holds'], says: 'A new transaction never reads two rows with one key in a unique index, unless the key has a NULL in it.' },
  { id: 'locks', section: 'waiting', title: 'Table locks', names: ['tried_compatible', 'released_compatible'], says: 'No request for a table lock leaves two transactions with locks that conflict.' },
  { id: 'rows', section: 'waiting', title: 'Row locks', names: ['one_holder', 'waits_for', 'free_to_take', 'held_by_open'], says: 'Two open transactions never hold locks on one row that conflict, and no lock on a row outlives its transaction.' },
  { id: 'deadlock', section: 'waiting', title: 'Deadlocks', names: ['deadlock_exact'], says: 'A deadlock is reported exactly when a wait leads back to the transaction that would wait.' },
];

export const theorem = (id: string) => numbered(theorems, id, 'theorem');

/** Figures and tables. Each kind counts for itself. */
const exhibits = [
  { id: 'parts', kind: 'Table' },
  { id: 'calls', kind: 'Table' },
  { id: 'update', kind: 'Figure' },
  { id: 'theorems', kind: 'Table' },
  { id: 'rests', kind: 'Figure' },
  { id: 'frame', kind: 'Figure' },
  { id: 'moments', kind: 'Figure' },
  { id: 'keys', kind: 'Figure' },
  { id: 'snapshots', kind: 'Figure' },
  { id: 'skew', kind: 'Figure' },
  { id: 'checks', kind: 'Table' },
  { id: 'speed', kind: 'Table' },
];

export function exhibit(id: string) {
  const it = exhibits.find((it) => it.id === id);
  if (!it) throw new Error(`The paper has no figure or table “${id}”`);
  const number = exhibits.filter((other) => other.kind === it.kind).indexOf(it) + 1;
  return { name: `${it.kind} ${number}`, anchor: `${it.kind.toLowerCase()}-${id}` };
}

export const references = [
  { id: 'fscq', by: 'Haogang Chen, Daniel Ziegler, Tej Chajed, Adam Chlipala, M. Frans Kaashoek and Nickolai Zeldovich', title: 'Using Crash Hoare Logic for Certifying the FSCQ File System', where: 'SOSP 2015', at: 'https://doi.org/10.1145/2815400.2815402' },
  { id: 'perennial', by: 'Tej Chajed, Joseph Tassarotti, M. Frans Kaashoek and Nickolai Zeldovich', title: 'Verifying Concurrent, Crash-safe Systems with Perennial', where: 'SOSP 2019', at: 'https://doi.org/10.1145/3341301.3359632' },
  { id: 'gojournal', by: 'Tej Chajed, Joseph Tassarotti, Mark Theng, Ralf Jung, M. Frans Kaashoek and Nickolai Zeldovich', title: 'GoJournal: a Verified, Concurrent, Crash-safe Journaling System', where: 'OSDI 2021', at: 'https://www.usenix.org/conference/osdi21/presentation/chajed' },
  { id: 'veribetrkv', by: 'Travis Hance, Andrea Lattuada, Chris Hawblitzel, Jon Howell, Rob Johnson and Bryan Parno', title: 'Storage Systems are Distributed Systems (So Verify Them That Way!)', where: 'OSDI 2020', at: 'https://www.usenix.org/conference/osdi20/presentation/hance' },
  { id: 'ironfleet', by: 'Chris Hawblitzel and others', title: 'IronFleet: Proving Practical Distributed Systems Correct', where: 'SOSP 2015', at: 'https://doi.org/10.1145/2815400.2815428' },
  { id: 'malecha', by: 'Gregory Malecha, Greg Morrisett, Avraham Shinnar and Ryan Wisnesky', title: 'Toward a Verified Relational Database Management System', where: 'POPL 2010', at: 'https://doi.org/10.1145/1706299.1706329' },
  { id: 'sel4', by: 'Gerwin Klein and others', title: 'seL4: Formal Verification of an OS Kernel', where: 'SOSP 2009', at: 'https://doi.org/10.1145/1629575.1629596' },
  { id: 'compcert', by: 'Xavier Leroy', title: 'Formal Verification of a Realistic Compiler', where: 'Communications of the ACM 52(7), 2009', at: 'https://doi.org/10.1145/1538788.1538814' },
  { id: 'verus', by: 'Andrea Lattuada and others', title: 'Verus: A Practical Foundation for Systems Verification', where: 'SOSP 2024', at: 'https://doi.org/10.1145/3694715.3695952' },
  { id: 'cubical', by: 'Carlo Angiuli, Guillaume Brunerie, Thierry Coquand, Robert Harper, Kuen-Bang Hou (Favonia) and Daniel R. Licata', title: 'Syntax and Models of Cartesian Cubical Type Theory', where: 'Mathematical Structures in Computer Science 31(4), 2021', at: 'https://doi.org/10.1017/S0960129521000347' },
  { id: 'stele', by: 'The Stele authors', title: 'Stele', where: 'Commit 21083e1, 22 December 2026', at: 'https://github.com/larsgart/stele/tree/21083e15e459a14b37bdd566973feca53893de6c' },
  { id: 'rattledb', by: 'The rattleDB authors', title: 'rattleDB', where: 'Commit 29d4534, 21 December 2026', at: 'https://github.com/Dampish0/rattledb/tree/29d4534f16ab879559067fb2c8a058ff01ed16e8' },
  { id: 'qedb', by: 'The QEDB authors', title: 'QEDB', where: 'Commit 2e2aa3a, 20 December 2026', at: 'https://github.com/relationalproof/qedb/tree/2e2aa3a660f4fa4ae7433b183e323bdaec0e6f79' },
  { id: 'rattlesql', by: 'The RattleSQL authors', title: 'RattleSQL', where: 'Commit f43eb24, 22 December 2026', at: 'https://github.com/RattleSQL/RattleSQL/tree/f43eb24b1f0a8ebe92dd56b328996e76075abcbd2eb325d656184a0fd0d95f6b' },
  { id: 'jomodb', by: 'Ryo Kanbayashi', title: 'JomoDB_rattle', where: 'Commit bf60a73, 22 December 2026', at: 'https://github.com/ryogrid/JomoDB_rattle/tree/bf60a73b2eee2157bcad23353184541d1a37a5e0' },
  { id: 'fonseca', by: 'Pedro Fonseca, Kaiyuan Zhang, Xi Wang and Arvind Krishnamurthy', title: 'An Empirical Study on the Correctness of Formally Verified Distributed Systems', where: 'EuroSys 2017', at: 'https://doi.org/10.1145/3064176.3064183' },
  { id: 'aws', by: 'Chris Newcombe, Tim Rath, Fan Zhang, Bogdan Munteanu, Marc Brooker and Michael Deardeuff', title: 'How Amazon Web Services Uses Formal Methods', where: 'Communications of the ACM 58(4), 2015', at: 'https://doi.org/10.1145/2699417' },
  { id: 's3', by: 'James Bornholt and others', title: 'Using Lightweight Formal Methods to Validate a Key-Value Storage Node in Amazon S3', where: 'SOSP 2021', at: 'https://doi.org/10.1145/3477132.3483540' },
  { id: 'foundationdb', by: 'Jingyu Zhou and others', title: 'FoundationDB: A Distributed Unbundled Transactional Key Value Store', where: 'SIGMOD 2021', at: 'https://doi.org/10.1145/3448016.3457559' },
  { id: 'sqlite', by: 'The SQLite project', title: 'How SQLite Is Tested', where: '', at: 'https://www.sqlite.org/testing.html' },
  { id: 'elle', by: 'Kyle Kingsbury and Peter Alvaro', title: 'Elle: Inferring Isolation Anomalies from Experimental Observations', where: 'PVLDB 14(3), 2020', at: 'https://doi.org/10.14778/3430915.3430918' },
  { id: 'fsync', by: 'Anthony Rebello, Yuvraj Patel, Ramnatthan Alagappan, Andrea C. Arpaci-Dusseau and Remzi H. Arpaci-Dusseau', title: 'Can Applications Recover from fsync Failures?', where: 'USENIX ATC 2020', at: 'https://www.usenix.org/conference/atc20/presentation/rebello' },
  { id: 'berenson', by: 'Hal Berenson, Phil Bernstein, Jim Gray, Jim Melton, Elizabeth O’Neil and Patrick O’Neil', title: 'A Critique of ANSI SQL Isolation Levels', where: 'SIGMOD 1995', at: 'https://doi.org/10.1145/223784.223785' },
  { id: 'adya', by: 'Atul Adya', title: 'Weak Consistency: A Generalized Theory and Optimistic Implementations for Distributed Transactions', where: 'PhD thesis, MIT, 1999', at: 'https://dspace.mit.edu/handle/1721.1/149899' },
  { id: 'ssi', by: 'Dan R. K. Ports and Kevin Grittner', title: 'Serializable Snapshot Isolation in PostgreSQL', where: 'PVLDB 5(12), 2012', at: 'https://doi.org/10.14778/2367502.2367523' },
];

export const reference = (id: string) => numbered(references, id, 'reference');

function numbered<T extends { id: string }>(list: T[], id: string, kind: string): T & { number: number } {
  const at = list.findIndex((it) => it.id === id);
  if (at < 0) throw new Error(`The paper has no ${kind} “${id}”`);
  return { ...list[at], number: at + 1 };
}

// ---- What the proof checker accepted

export function statement(name: string): Statement {
  const found = statements.find((it) => it.name === name);
  if (!found) throw new Error(`proofs/statements.json has no theorem “${name}”, which the paper quotes`);
  return { ...found, line: source(found).line };
}

/** The mark of a theorem follows the list of claims: open for the design, full once the code is proved. */
export function box(name: string): 'box' | 'box full' {
  const label = claims.find((it) => it.theorems.some((other) => other.name === name))?.label;
  if (label === 'proved-design') return 'box';
  if (label === 'proved-code') return 'box full';
  throw new Error(`proofs/claims.json doesn’t say that “${name}” is proved, but the paper does`);
}

// ---- A statement in which each name leads to its definition

/** `Rattle.lemma_core.specs.Lemmas.Unique` is engine/lemma_core/specs/Lemmas/Unique.antt. */
function file(module: string): string | undefined {
  const [, crate, kind, ...rest] = module.match(/^Rattle\.(\w+)\.(specs|types)(?:\.(.*))?$/) ?? [];
  if (!crate) return undefined;
  if (kind === 'types') return `engine/${crate}/tests/types.antt`;
  return `engine/${crate}/specs/${rest[0] ? rest[0].replaceAll('.', '/') : 'Lib'}.antt`;
}

const escaped = (name: string) => name.replace(/[?.*+^$()[\]{}|\\]/g, '\\$&');

/** The line that defines a name: at the left edge, or as a constructor inside its type. */
function definition(path: string, name: string): number | undefined {
  const lines = read(path).split('\n');
  const outer = new RegExp(`^(?:abbrev )?(?:pub )?(?:record |data )?${escaped(name)}(?=[ :])`);
  const inner = new RegExp(`^\\s+(?:abbrev )?(?:pub )?${escaped(name)} .*(?:: |→ )`);
  const at = [outer, inner].map((it) => lines.findIndex((line) => it.test(line))).find((it) => it >= 0);
  return at === undefined ? undefined : at + 1;
}

/** Every name that a file takes from another one of the engine's, and the file and name it has there. */
function imports(path: string): Map<string, [file: string, name: string]> {
  const found = new Map<string, [string, string]>();
  for (const [, module, names] of read(path).matchAll(/^from (\S+) use\s+((?:.*,\n)*.*)$/gm)) {
    const from = file(module);
    if (!from) continue;
    for (const it of names.split(',')) {
      const [name, as = name] = it.trim().split(/ as /);
      found.set(as, [from, name]);
    }
  }
  return found;
}

const html = (text: string) => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
const word = /[\p{L}_][\p{L}\p{N}_?'₀-₉]*(?:-[\p{L}\p{N}_?']+)*/gu;

export function linked(it: Statement): string {
  const from = imports(it.file);
  const text = [...it.under, it.statement].join('\n');
  // A name that the statement gives to something of its own isn't the definition of that name.
  const own = new Set([...text.matchAll(/[({]([^(){}:]+) : /g), ...text.matchAll(/λ ([^.]+)\./g)].flatMap(([, names]) => names.trim().split(/\s+/)));
  let start = 0;
  let out = '';
  for (const found of text.matchAll(word)) {
    const [name] = found;
    out += html(text.slice(start, found.index));
    start = found.index + name.length;
    if (name === it.name && /(^|\n)\s*(pub )?$/.test(text.slice(0, found.index))) {
      out += `<b>${name}</b>`;
      continue;
    }
    const field = text[found.index - 1] === '.';
    const [path, there] = from.get(name) ?? [it.file, name];
    const line = own.has(name) || field || ['pub', 'mod', 'where', 'let', 'in'].includes(name) ? undefined : definition(path, there);
    const href = line && link(path, line);
    out += href ? `<a href="${href}">${html(name)}</a>` : html(name);
  }
  return lines(out + html(text.slice(start)));
}

/** Code whose lines are wrapped under their own beginning, if they have to be */
export const lines = (code: string) =>
  code.split('\n').map((line) => `<span class="line" style="--in: ${line.search(/\S|$/)}">${line}\n</span>`).join('');
export const plain = (code: string) => lines(html(code));

/** What a check gave. If it hasn't run, or hasn't passed, the sentence about it isn't there either. */
export const result = (name: string) => results.find((it) => it.check === name && it.outcome === 'passed');
export type Counts = Record<string, number>;

// ---- Pieces of source, found by their first line

export interface Piece {
  text: string;
  path: string;
  line: number;
}

/** The lines from the first one that starts so, up to a line that is only `end`. An empty `end` isn't part of the piece. */
export function piece(path: string, start: string, end = '}'): Piece {
  const lines = read(path).split('\n');
  const from = lines.findIndex((line) => line.startsWith(start));
  const to = lines.findIndex((line, i) => i > from && line === end);
  if (from < 0 || to < 0) throw new Error(`${path} has no “${start}”, which the paper shows`);
  return { text: lines.slice(from, end === '' ? to : to + 1).join('\n'), path, line: from + 1 };
}

/** What a theorem says, without its proof. */
export function claim(name: string): Piece {
  const it = statement(name);
  return { text: it.statement, path: it.file, line: it.line };
}

/** The name of a planted bug, if it's in the list that the tests use. */
export function planted(part: string, name: string): string {
  const all: { name: string }[] = JSON.parse(read(`engine/${part}/faults.json`));
  if (!all.some((it) => it.name === name)) throw new Error(`engine/${part}/faults.json has no bug “${name}”, which the paper names`);
  return name;
}
