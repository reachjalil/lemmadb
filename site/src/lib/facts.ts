/** Numbers about the source, counted while the site is built, so that no page can be out of date. */
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { brotliCompressSync } from 'node:zlib';

import names from '../data/parts.json' with { type: 'json' };
import { old } from './results.ts';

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

/** The Rattle compiler's verdict on the code, from proofs/results/rattle.json. Until that file is there, nothing is proved code,
 *  and neither is anything once the engine has changed since.
 *  It holds { "commit", "rattle", "date", "log", "crates": { "lemma_row": { "accepted": true, "open_goals": 0 }, … } }. */
const verdict = join(root, 'proofs/results/rattle.json');
const crates: Record<string, { accepted: boolean; open_goals: number }> = existsSync(verdict) && !old.has('rattle')
  ? JSON.parse(readFileSync(verdict, 'utf8')).crates
  : {};
for (const name of Object.keys(crates)) {
  if (!parts.some((it) => `lemma_${it.name}` === name)) throw new Error(`rattle.json names ${name}, which is no part of the engine`);
}
const accepted = (name: string) => crates[`lemma_${name}`]?.accepted === true && crates[`lemma_${name}`].open_goals === 0;
const proved = parts.filter((it) => accepted(it.name));
const words = ['no', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight'];
/** What the pages say about it. */
export const code = {
  all: proved.length === parts.length,
  short: proved.length === 0
    ? 'The code is tested, and the Rattle compiler hasn’t accepted it yet.'
    : proved.length === parts.length
      ? 'The Rattle compiler has accepted the code of every part of the engine, each function against its contract.'
      : `The Rattle compiler has accepted the code of ${words[proved.length]} of the engine’s ${words[parts.length]} parts. The rest is tested.`,
  covers: proved.length === 0 ? 'Nothing yet' : proved.length === parts.length ? `All ${words[parts.length]} parts of the engine` : proved.map((it) => it.name).join(', '),
};
