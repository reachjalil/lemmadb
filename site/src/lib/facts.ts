/** Numbers about the source, counted while the site is built, so that no page can be out of date. */
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { gzipSync } from 'node:zlib';

import { old } from './results.ts';

const root = join(process.cwd(), '..');

/** About how many kB a browser loads for a file. Cloudflare compresses it while it sends it, and gzip comes close to that. */
export const loaded = (file: string) => Math.round(gzipSync(readFileSync(file)).length / 10_000) * 10;

export const count = (n: number) => n.toLocaleString('en-US');

/** Lines with code in them, counted by the script that also counts for the README */
const counted = JSON.parse(execFileSync('python3', ['scripts/parts.py', '--counts'], { encoding: 'utf8' })) as {
  parts: { name: string; what: string; rattle: number; proof: number; bugs: number }[];
  around: number;
  model: number;
};
/** The engine part by part: lines of Rattle, lines of definitions and proofs, and planted bugs */
export const parts = counted.parts;
/** The Rust around the engine */
export const around = counted.around;
/** Definitions and proofs about the small model of the disk. No contract names it */
export const model = counted.model;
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
 *  It holds { "commit", "rattle", "date", "log", "crates": { "lemma_row": { "accepted": true, "open_goals": 0 }, … },
 *  "program": { "name": "lemma_restart", "accepted": true, … } }. */
const verdict = join(root, 'proofs/results/rattle.json');
const { crates, program }: { crates: Record<string, { accepted: boolean; open_goals: number }>; program?: { accepted: boolean } } =
  existsSync(verdict) && !old.has('rattle') ? JSON.parse(readFileSync(verdict, 'utf8')) : { crates: {} };
for (const name of Object.keys(crates)) {
  if (!parts.some((it) => `lemma_${it.name}` === name)) throw new Error(`rattle.json names ${name}, which is no part of the engine`);
}
const accepted = (name: string) => crates[`lemma_${name}`]?.accepted === true && crates[`lemma_${name}`].open_goals === 0;
const proved = parts.filter((it) => accepted(it.name));
/** Whether it has also given its verdict on engine/lemma_restart, a whole program that links every part */
const whole = proved.length === parts.length && program?.accepted === true;
const words = ['no', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine'];
/** What the pages say about it. */
export const code = {
  all: proved.length === parts.length,
  whole,
  short: proved.length === 0
    ? 'The code is tested, and the Rattle compiler hasn’t accepted it yet.'
    : proved.length === parts.length
      ? `The Rattle compiler has accepted the code of every part of the engine against its contracts${whole ? ', and a whole program that links them all' : ''}.`
      : `The Rattle compiler has accepted the code of ${words[proved.length]} of the engine’s ${words[parts.length]} parts. The rest is tested.`,
  covers: proved.length === 0 ? 'Nothing yet' : proved.length === parts.length ? `All ${words[parts.length]} parts of the engine` : proved.map((it) => it.name).join(', '),
};
