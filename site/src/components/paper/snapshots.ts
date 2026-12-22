/** One number that three writers change, and two transactions that read it after every call. */
import type { Engine } from '../../lib/engine';

const starts = 100;

export const calls: { says: string; who?: 'A' | 'B' | 'C'; does?: number | 'commit' | 'abort' | 'vacuum' }[] = [
  { says: `The balance is ${starts}.` },
  { who: 'A', does: 70, says: 'A sets it to 70.' },
  { who: 'A', does: 'commit', says: 'A commits.' },
  { who: 'B', does: 0, says: 'B sets it to 0.' },
  { who: 'B', does: 'abort', says: 'B rolls back.' },
  { who: 'C', does: 75, says: 'C sets it to 75.' },
  { who: 'C', does: 'commit', says: 'C commits.' },
  { does: 'vacuum', says: 'VACUUM' },
];

/** Both readers begin after this call, unless somebody picks another one. */
export const begins = 1;

export interface Moment {
  /** What the REPEATABLE READ and the READ COMMITTED reader see. Before they begin, that is nothing. */
  sees: [repeatable?: number, committed?: number];
  stored: number;
}

export function run(it: Engine, begins: number): Moment[] {
  const must = (done: boolean) => {
    if (!done) throw new Error('The engine refused a call in the figure of snapshots');
  };
  it.fresh();
  const first = it.begin(false);
  const row = it.insert(first, starts);
  must(row > 0 && it.commit(first));
  const writers: Record<string, number> = {};
  let readers: number[] = [];
  return calls.map(({ who, does }, i) => {
    if (does === 'vacuum') it.vacuum();
    else if (who && does === 'commit') must(it.commit(writers[who]));
    else if (who && does === 'abort') must(it.abort(writers[who]));
    else if (who) must(it.update((writers[who] = it.begin(false)), row, does as number));
    if (i === begins) readers = [it.begin(true), it.begin(false)];
    return { sees: [readers[0], readers[1]].map((xid) => (xid ? it.read(xid, row) : undefined)) as Moment['sees'], stored: it.stored() };
  });
}

/** The text of a cell: what a reader sees, or nothing before it begins. */
export const cell = (value: number | undefined) => (value === undefined ? '' : String(value));

export function live(table: HTMLTableElement) {
  const rows = [...table.tBodies[0].rows];
  let engine: Promise<Engine> | undefined;
  const load = () => (engine ??= import('../../lib/engine').then(async ({ start }) => start(await fetch(table.dataset.wasm!))));
  const show = async (begins: number) => {
    const moments = run(await load(), begins);
    rows.forEach((row, i) => {
      row.classList.toggle('begins', i === begins);
      row.querySelectorAll('[data-reader]').forEach((it, k) => {
        it.textContent = cell(moments[i].sees[k]);
        it.classList.toggle('open', i >= begins);
        it.classList.toggle('changed', i > begins && moments[i].sees[k] !== moments[i - 1].sees[k]);
      });
      row.querySelector('[data-stored]')!.textContent = String(moments[i].stored);
    });
  };
  table.classList.remove('still');
  // The engine is small, but it can still wait until someone is about to use it.
  table.addEventListener('pointerenter', load, { once: true });
  table.addEventListener('focusin', load, { once: true });
  table.addEventListener('change', (event) => show(Number((event.target as HTMLInputElement).value)));
}
