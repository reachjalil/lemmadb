/** Numbers about the source, counted while the site is built, so that no page can be out of date. */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { brotliCompressSync } from 'node:zlib';

const root = join(process.cwd(), '..');

function files(folder: string, ending: string): string[] {
  return readdirSync(join(root, folder), { recursive: true, withFileTypes: true })
    .filter((it) => it.isFile() && it.name.endsWith(ending))
    .map((it) => join(it.parentPath, it.name));
}

const lines = (paths: string[]) => paths.reduce((sum, path) => sum + readFileSync(path, 'utf8').split('\n').length - 1, 0);

export const engineLines = lines(files('crates/lemmadb-core/src', '.rs'));
const wasm = readFileSync('src/engine.wasm');
export const wasmBytes = wasm.length;
export const wasmSent = brotliCompressSync(wasm).length;

export const count = (n: number) => n.toLocaleString('en-US');
/** To the nearest hundred, for a number that changes with every commit. */
export const about = (n: number) => count(Math.round(n / 100) * 100);
