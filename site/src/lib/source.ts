/** The program's own source, read by area while the site is built. Tests are left out. */
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';

const root = join(process.cwd(), '..');

export interface Area {
  name: string;
  /** The engine's design has theorems about it. What is around the engine is ordinary Rust. */
  engine: boolean;
  files: string[];
  lines: string[];
}

/** Each file belongs to the first area whose pattern fits, so every line is counted once. */
const areas: [name: string, files: RegExp][] = [
  ['Rows', /lemma_row/],
  ['Index keys', /lemma_key/],
  ['Snapshots', /lemma_mvcc/],
  ['Locks', /lemma_lock/],
  ['Indexes', /lemma_index/],
  ['Log', /lemma_wal|lemma_core\/ops/],
  ['Queries', /lemma_exec|lemma_core\/plan/],
  ['Transactions and recovery', /^crates\/lemmadb-core/],
  ['Reading SQL', /src\/sql\/(lex|parse|ast|print)/],
  ['Types', /src\/sql\/types/],
  ['Running SQL', /src\/sql/],
  ['Protocol', /src\/wire/],
  ['Files and sessions', /src\/(log|store)/],
  ['Program', /^crates\/lemmadb\//],
];

/** The lines of a file, without the module of its tests. */
function program(text: string): string[] {
  const lines = text.replace(/\n$/, '').split('\n');
  const kept: string[] = [];
  for (let i = 0; i < lines.length; i++) {
    if (lines[i] === '#[cfg(test)]') {
      i += 1;
      if (/\{$/.test(lines[i])) while (lines[i] !== '}') i += 1;
    } else kept.push(lines[i]);
  }
  return kept;
}

function read(folder: string) {
  return readdirSync(join(root, folder), { recursive: true, withFileTypes: true })
    .filter((it) => it.isFile() && it.name.endsWith('.rs') && it.name !== 'tests.rs')
    .map((it) => relative(root, join(it.parentPath, it.name)))
    .sort();
}

export const source: Area[] = areas.map(([name]) => ({ name, engine: false, files: [], lines: [] }));
for (const file of [...read('crates/lemmadb-core/src'), ...read('crates/lemmadb/src')]) {
  const area = source[areas.findIndex(([, files]) => files.test(file))];
  area.engine = file.startsWith('crates/lemmadb-core/');
  area.files.push(file);
  area.lines.push(...program(readFileSync(join(root, file), 'utf8')));
}

export const total = (list: Area[]) => list.reduce((sum, it) => sum + it.lines.length, 0);
