/** What proofs/ says, read while the site is built, so that no page can say more than the checks did. */
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { repository } from './repository.ts';

const root = join(process.cwd(), '..');
/** A folder with made-up results, for working on a page before there are real ones. The page then says so. */
export const sample = process.env.LEMMADB_SAMPLE;
const from = sample ?? root;
const read = (path: string) => JSON.parse(readFileSync(join(from, path), 'utf8'));
const here = (path: string) => existsSync(join(from, path));
/** Every .json file of a folder, with its path in the repository */
export const folder = (path: string): { path: string; content: any }[] =>
  (here(path) ? readdirSync(join(from, path)) : [])
    .filter((it) => it.endsWith('.json'))
    .map((it) => ({ path: `${path}/${it}`, content: read(`${path}/${it}`) }));

/** Each label of a claim, with its name and its mark, which site.css draws */
export const labels = {
  'proved-code': ['Proved code', 'box full'],
  'proved-design': ['Proved design', 'box'],
  tested: ['Tested', 'box test'],
  trusted: ['Trusted', 'box trust'],
  missing: ['Not supported yet', 'box none'],
} as const;
export type Label = keyof typeof labels;

export interface Claim {
  id: string;
  area: string;
  label: Label;
  says: string;
  /** The exact condition, and what the claim doesn't say */
  means: string;
  theorems: { name: string; file: string }[];
  /** Names of results, or paths of tests */
  tests: string[];
  /** The parts of the engine whose code the claim is about, if the Rattle compiler accepted them */
  crates?: string[];
  /** The program that links them, if the claim is about its verdict */
  program?: string;
}

export interface Statement {
  name: string;
  file: string;
  line: number;
  statement: string;
  comment: string;
  /** Parameters of the blocks that it stands in */
  under: string[];
}

/** What proofs/record.py writes for each check */
export interface Result {
  check: string;
  asks: string;
  command: string;
  commit: string;
  date: string;
  machine: string;
  versions: Record<string, string>;
  counts: Record<string, number | Record<string, number>>;
  seconds: number;
  outcome: string;
  /** Where GitHub shows all that it printed, if it ran there */
  run?: string;
  reads: { files: number; sha256: string };
}

/** Where a check ran, for people. GitHub gives each job another machine, so there the kind of processor says little. */
export const ranOn = ({ run, machine }: Result) => (run ? 'GitHub’s machines, 4 cores, 16 GiB, Linux x86_64' : machine);

const said: { claims: Claim[]; gaps: string[] } = here('proofs/claims.json') ? read('proofs/claims.json') : { claims: [], gaps: [] };
export const { claims, gaps } = said;
export const statements: Statement[] = here('proofs/statements.json') ? read('proofs/statements.json').theorems : [];

/** Short names of the checks, in an order for reading. One that isn't listed goes by its own name and comes last. */
export const names: Record<string, string> = {
  rattle: 'the Rattle compiler',
  'rattle-again': 'the second kernel and the compiler’s proofs',
  'rattle-faults': 'the Rattle compiler and planted bugs',
  theorems: 'the proof checker',
  'theorems-again': 'the second kernel and the theorems',
  sources: 'a search for shortcuts',
  generated: 'the generated Rust',
  host: 'the engine’s own tests',
  histories: 'every short history',
  faults: 'planted bugs',
  agree: 'histories against the contracts',
  'agree-parts': 'calls against the contracts',
  postgres: 'histories against PostgreSQL',
  'postgres-operators': 'queries against PostgreSQL',
  'postgres-locks': 'locks against PostgreSQL',
  tests: 'the tests of the Rust around it',
  crashes: 'killing the program',
  'sql-scripts': 'SQL scripts against PostgreSQL',
  'sql-random': 'random SQL against PostgreSQL',
  corpus: 'SQL that somebody else chose',
  protocol: 'the protocol’s tests',
};
const place = ({ check }: Result) => (check in names ? Object.keys(names).indexOf(check) : Infinity);
export const results = folder('proofs/results')
  .map((it): Result => it.content)
  .sort((a, b) => (place(a) === place(b) ? a.check.localeCompare(b.check) : place(a) - place(b)));

/** The results about files that have changed since. record.py knows which files a check depends on. */
export const old = new Set<string>();
if (results.length && !sample) {
  const ask = 'import json, record; print(json.dumps({name: record.digest(it.reads) for name, it in record.CHECKS.items()}))';
  try {
    const now = JSON.parse(execFileSync('python3', ['-B', '-c', ask], { cwd: join(root, 'proofs'), encoding: 'utf8' }));
    for (const it of results) if (now[it.check]?.sha256 !== it.reads.sha256) old.add(it.check);
  } catch (error) {
    console.warn('Nobody knows whether the results in proofs/ are old, since record.py gave no answer:', error);
  }
}

const areas: [id: string, name: string][] = [
  ['recovery', 'Crash recovery'],
  ['log', 'The log'],
  ['isolation', 'Transactions'],
  ['visibility', 'Snapshots'],
  ['cleaning', 'Cleaning up'],
  ['locks', 'Locks'],
  ['waiting', 'Waiting'],
  ['indexes', 'Indexes'],
  ['keys', 'Index keys'],
  ['queries', 'Queries'],
  ['operators', 'Sorting, joining, filtering'],
  ['rows', 'Rows and values'],
  ['sql', 'SQL'],
  ['protocol', 'Protocol'],
  ['storage', 'Files and disk'],
];
for (const { id, area, label } of claims) {
  if (!(label in labels) || !areas.some(([it]) => it === area)) throw new Error(`claim ${id} has an area or a label that the site doesn't know`);
}
export const byArea = areas
  .map(([id, name]) => ({ id, name, claims: claims.filter((it) => it.area === id) }))
  .filter((it) => it.claims.length);

/** The commit that the site is built from. A link to a line names it, since on main the line soon is another one.
 *  It is on GitHub for all that is live, which scripts/ship.sh sees to. */
const built = (() => {
  try {
    return execFileSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).trim();
  } catch {
    return 'main'; // A copy of the files without their history
  }
})();

/** Where something is in the repository */
export const commit = (id: string) => `${repository}/tree/${id}`;
export const web = (path: string, line?: number) => `${repository}/blob/${line ? `${built}/${path}#L${line}` : `main/${path}`}`;

/** Where a statement is. The line is looked up again, since the file can have moved on. */
export function source({ file, line, statement }: Statement): { href: string; line: number } {
  const text = readFileSync(join(root, file), 'utf8');
  const at = text.indexOf(`${statement}\n`);
  if (at >= 0) line = text.slice(0, at).split('\n').length;
  else console.warn(`${file} no longer has a theorem as proofs/statements.json gives it. Run proofs/table.py`);
  const checked = results.find((it) => it.check === 'theorems')?.commit;
  return { line, href: at >= 0 || !checked ? web(file, line) : `${repository}/blob/${checked}/${file}#L${line}` };
}

/** A sentence of claims.json or of a source as HTML: `code`, and quotation marks as the site sets them */
export const typeset = (text: string) =>
  text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .split(/(`[^`]+`|COLLATE "\w+")/)
    .map((it, i) => (i % 2 ? `<code>${it.replaceAll('`', '')}</code>` : it.replace(/"([^"]*)"/g, '“$1”').replaceAll("'", '’')))
    .join('');
export const day = (date: string) =>
  new Date(date).toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' });
