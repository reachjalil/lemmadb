/** What benchmarks/ measured, read while the site is built. Without a result there is no page about it. */
import { folder } from './results';

export type System = 'LemmaDB' | 'PostgreSQL' | 'SQLite';
/** Over the protocol, or as a library inside one program */
export type Through = 'server' | 'library';
interface Which {
  database: System;
  through: Through;
}

/** One kind of work with one number of clients, in what benchmarks/run.py writes */
export interface Speed extends Which {
  work: string;
  clients: number;
  per_second: number;
  per_second_by_round: number[];
  median_us: number;
  p95_us: number;
  p99_us: number;
  count: number;
  failures: number;
  unit: 'us' | 'ns';
  /** How many pieces of work took this long, or up to 1/64 longer */
  times: [shortest: number, count: number][];
}

export interface Once extends Which {
  new_seconds: number[];
  open_seconds: number[];
  memory_new_bytes: number;
  memory_filled_bytes: number;
}

export interface Report {
  path: string;
  started: string;
  commit: string;
  has_changes: boolean;
  arguments: { rounds: number; seconds: number; rows: number };
  machine: { name: string; system: string; processor: string; cores: number; memory_bytes: number };
  versions: Record<string, string>;
  settings: Record<string, string | Record<string, string>>;
  /** Microseconds for each of some flushes with no database at all */
  flush_us: number[];
  once: Once[];
  speed: Speed[];
  sizes: { server_bytes: Record<string, number>; library_bytes: Record<string, number>; code_lines: Record<string, number> };
  load: { before: number[] };
}

/** The results, the newest first */
export const reports = folder('benchmarks/results')
  .map(({ path, content }): Report => ({ path, ...content }))
  .filter((it) => {
    const known = Array.isArray(it.speed) && Array.isArray(it.once) && it.sizes?.code_lines && it.flush_us?.length;
    const compares = known && it.speed.some((one) => one.database === 'LemmaDB') && it.speed.some((one) => one.database !== 'LemmaDB');
    if (!compares) console.warn(`${it.path} is left out of /benchmarks: ${known ? 'it compares LemmaDB with nothing' : 'it has another form'}`);
    return compares;
  })
  .sort((a, b) => b.started.localeCompare(a.started));
export const latest: Report | undefined = reports[0];

export const median = (of: number[]) => [...of].sort((a, b) => a - b)[of.length >> 1];

/** One digit after the point below ten, and none above. A run doesn't say more than that. */
export const digits = (n: number) => (n < 9.95 ? n.toFixed(1) : Math.round(n).toLocaleString('en-US'));
export const time = (us: number) =>
  us < 1 ? `${digits(us * 1000)} ns` : us < 1000 ? `${digits(us)} µs` : us < 1e6 ? `${digits(us / 1000)} ms` : `${digits(us / 1e6)} s`;
export const bytes = (n: number) => (n < 2 ** 20 ? `${digits(n / 2 ** 10)} KiB` : n < 2 ** 30 ? `${digits(n / 2 ** 20)} MiB` : `${digits(n / 2 ** 30)} GiB`);
/** Three digits and then zeros, since the next ones differ from run to run */
export const rate = (n: number) => Number(n.toPrecision(3)).toLocaleString('en-US');
export const times = (ratio: number) => `${ratio < 0.0995 ? Number(ratio.toPrecision(2)) : ratio < 0.995 ? ratio.toFixed(2) : digits(ratio)}×`;
