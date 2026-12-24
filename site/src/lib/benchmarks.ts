/** What benchmarks/ measured, read while the site is built. Without a result there is no page about it. */
import { folder } from './results.ts';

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
  /** In the middle one of the rounds. The file has the average, which a single slow round can halve. */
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
  /** The same after all rounds, when many rows have changed. The first result doesn't have it. */
  open_after_work_seconds?: number[];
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
  /** Microseconds for each of some flushes with no database at all, at the end of a file that grows */
  flush_us: number[];
  /** The same inside a file that keeps its length. The first results don't have it. */
  flush_within_us?: number[];
  once: Once[];
  speed: Speed[];
  sizes: { server_bytes: Record<string, number>; library_bytes: Record<string, number>; code_lines: Record<string, number> };
  /** Another build of LemmaDB, whose server did the same work in the same rounds. The results of 0.1.0 and 0.2.0 don't have it. */
  other_builds?: { speed: (Omit<Speed, 'database'> & { database: string })[]; sizes: { server_bytes: Record<string, number> } };
  load: { before: number[] };
}

export const median = (of: number[]) => [...of].sort((a, b) => a - b)[of.length >> 1];

/** The results, the newest first */
export const reports = folder('benchmarks/results')
  .map(({ path, content }): Report => ({
    path, ...content, speed: content.speed?.map((one: Speed) => ({ ...one, per_second: median(one.per_second_by_round) })),
  }))
  .filter((it) => {
    const known = Array.isArray(it.speed) && Array.isArray(it.once) && it.sizes?.code_lines && it.flush_us?.length;
    const compares = known && it.speed.some((one) => one.database === 'LemmaDB') && it.speed.some((one) => one.database !== 'LemmaDB');
    if (!compares) console.warn(`${it.path} is left out of /benchmarks: ${known ? 'it compares LemmaDB with nothing' : 'it has another form'}`);
    return compares;
  })
  .sort((a, b) => b.started.localeCompare(a.started));
/** The newest one about a version that is published. If a name says "-after-0.2.0", its numbers are of what comes after that. */
export const latest: Report | undefined = reports.find((it) => !it.path.includes('-after-'));

/** The kinds of work, in an order for reading */
export const work: Record<string, [name: string, says: string]> = {
  insert: ['Insert a row', 'one commit for each'],
  transfer: ['Move money', 'two updates and a commit'],
  read: ['Read a row by its key', 'one row of the table'],
  'first-ten': ['First ten in order', 'from an index on the name'],
};
export interface Pair {
  mine: Speed;
  other: Speed;
  /** How much LemmaDB did in a second, as a multiple of what the other one did */
  ratio: number;
}
/** What LemmaDB did, beside the same work of each other database */
export const pairs: Pair[] = Object.keys(work).flatMap((kind) => {
  const same = latest?.speed.filter((one) => one.work === kind) ?? [];
  return same.filter((mine) => mine.database === 'LemmaDB').sort((a, b) => a.clients - b.clients).flatMap((mine) =>
    same.filter((other) => other !== mine && other.through === mine.through && other.clients === mine.clients)
      .map((other) => ({ mine, other, ratio: mine.per_second / other.per_second })));
});
/** Runs of the same thing differ by a few percent, so up to this multiple two databases count as equally fast. */
export const near = 1.1;
export const faster = pairs.filter((one) => one.ratio > near);
/** Where it was faster, but not in each of its rounds than the other one in any */
export const unsure = faster.filter(({ mine, other }) => Math.min(...mine.per_second_by_round) <= Math.max(...other.per_second_by_round));
export const slower = pairs.filter((one) => one.ratio < 1 / near);

/** What the server did in a second if it was built with musl, beside the build that all other numbers are about */
export const withMusl = (latest?.other_builds?.speed ?? []).filter((one) => /musl/.test(one.database)).flatMap((other) =>
  (latest?.speed ?? []).filter((one) => one.database === 'LemmaDB' && one.through === 'server' && one.work === other.work && one.clients === other.clients)
    .map((mine) => ({ work: mine.work, clients: mine.clients, mine: mine.per_second, musl: median(other.per_second_by_round) })));

/** Whether it was a virtual machine in a data center, which shares its hardware. The kernels there have their names in them. */
export const rented = !!latest && /github|azure|aws|gcp/i.test(`${latest.machine.name} ${latest.machine.system}`);

/** One digit after the point below ten, and none above. A run doesn't say more than that. */
export const digits = (n: number) => (n < 9.95 ? n.toFixed(1) : Math.round(n).toLocaleString('en-US'));
export const time = (us: number) =>
  us < 1 ? `${digits(us * 1000)} ns` : us < 1000 ? `${digits(us)} µs` : us < 1e6 ? `${digits(us / 1000)} ms` : `${digits(us / 1e6)} s`;
export const bytes = (n: number) => (n < 2 ** 20 ? `${digits(n / 2 ** 10)} KiB` : n < 2 ** 30 ? `${digits(n / 2 ** 20)} MiB` : `${digits(n / 2 ** 30)} GiB`);
/** Three digits and then zeros, since the next ones differ from run to run */
export const rate = (n: number) => Number(n.toPrecision(3)).toLocaleString('en-US');
export const times = (ratio: number) => `${ratio < 0.0995 ? Number(ratio.toPrecision(2)) : ratio < 0.995 ? ratio.toFixed(2) : digits(ratio)}×`;
