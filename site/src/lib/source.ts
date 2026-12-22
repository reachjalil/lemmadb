/** The program's own source, read by area while the site is built. Tests are left out. */
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';

const root = join(process.cwd(), '..');

export interface Area {
  name: string;
  /** The engine is in Rattle, and there are theorems about its design. What is around it is ordinary Rust. */
  engine: boolean;
  lines: string[];
}

/** The engine by its parts, each in a folder of its own */
const engine: [name: string, folder: string][] = [
  ['Rows', 'row'],
  ['Index keys', 'key'],
  ['Snapshots', 'mvcc'],
  ['Locks', 'lock'],
  ['Indexes', 'index'],
  ['Log', 'wal'],
  ['Queries', 'exec'],
  ['Transactions and recovery', 'core'],
];

/** What is around it. Each file belongs to the first area whose pattern fits, so every line is counted once. */
const around: [name: string, files: RegExp][] = [
  ['Reading SQL', /^sql\/(lex|parse|ast|print)/],
  ['Types', /^sql\/types/],
  ['Running SQL', /^sql/],
  ['Protocol', /^wire/],
  ['Files and sessions', /^(log|store)/],
  ['Program', /^/],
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

/** The files of a folder with this ending, each with its lines */
function read(folder: string, ending: string) {
  return readdirSync(join(root, folder), { recursive: true, withFileTypes: true })
    .filter((it) => it.isFile() && it.name.endsWith(ending) && it.name !== `tests${ending}`)
    .map((it) => join(it.parentPath, it.name))
    .sort()
    .map((path) => ({ file: relative(join(root, folder), path), lines: program(readFileSync(path, 'utf8')) }));
}

const rust = read('crates/lemmadb/src', '.rs').map((it) => ({ ...it, area: around.findIndex(([, files]) => files.test(it.file)) }));
export const source: Area[] = [
  ...engine.map(([name, folder]) => ({ name, engine: true, lines: read(`engine/lemma_${folder}/src`, '.rt').flatMap((it) => it.lines) })),
  ...around.map(([name], i) => ({ name, engine: false, lines: rust.filter((it) => it.area === i).flatMap((it) => it.lines) })),
];

export const total = (list: Area[]) => list.reduce((sum, it) => sum + it.lines.length, 0);
