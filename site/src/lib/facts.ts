/** Numbers about the source, counted while the site is built, so that no page can be out of date. */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { brotliCompressSync } from 'node:zlib';

import names from '../data/parts.json';

const root = join(process.cwd(), '..');

function files(folder: string, ending: string): string[] {
  return readdirSync(join(root, folder), { recursive: true, withFileTypes: true })
    .filter((it) => it.isFile() && it.name.endsWith(ending))
    .map((it) => join(it.parentPath, it.name));
}

const lines = (paths: string[]) => paths.reduce((sum, path) => sum + readFileSync(path, 'utf8').split('\n').length - 1, 0);

const wasm = readFileSync('src/engine.wasm');
export const wasmBytes = wasm.length;
export const wasmSent = brotliCompressSync(wasm).length;

export const count = (n: number) => n.toLocaleString('en-US');
/** To the nearest hundred, for a number that changes with every commit. */
export const about = (n: number) => count(Math.round(n / 100) * 100);

/** The engine part by part: lines of Rattle, lines of statements and proofs, and planted bugs.
 *  The invariants in proofs/ are left out, because only the Rattle compiler can check them. */
export const parts = (names as [string, string][]).map(([name, what]) => ({
  name,
  what,
  rattle: lines(files(`engine/lemma_${name}`, '.rt')),
  proof: lines(files(`engine/lemma_${name}/specs`, '.antt')),
  bugs: JSON.parse(readFileSync(join(root, `engine/lemma_${name}/faults.json`), 'utf8')).length as number,
}));
const sum = (of: 'rattle' | 'proof' | 'bugs') => parts.reduce((all, it) => all + it[of], 0);
export const all = { rattle: sum('rattle'), proof: sum('proof'), bugs: sum('bugs') };

/** A function as it stands in the Rattle source, from its first line to the brace that ends it. */
export function rattle(file: string, start: string): string {
  const text = readFileSync(join(root, file), 'utf8');
  const from = text.indexOf(start);
  if (from < 0) throw new Error(`${file} has no ${start}`);
  return text.slice(from, text.indexOf('\n}\n', from) + 2);
}

/** A line that a page quotes has to be in the source, word for word. */
export function quoted(file: string, line: string): string {
  if (!readFileSync(join(root, file), 'utf8').includes(line)) throw new Error(`${file} doesn't say: ${line}`);
  return line;
}
