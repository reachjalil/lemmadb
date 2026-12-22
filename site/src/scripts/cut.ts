import { type Commit, type Engine, start } from '../lib/engine';

const words = ['No', 'One', 'Two', 'Three', 'Four'];

/** One or two sentences on what is left of a log that stops at a byte. */
export function describe(commits: Commit[], at: number, good: number): string {
  const whole = commits.filter((it) => it.end <= good).length;
  const says = `${words[whole]} commit${whole === 1 ? ' is' : 's are'} whole.`;
  if (whole === commits.length) return `${says} Nothing was lost.`;
  const torn = at - good;
  if (torn === 0) return `${says} The next one, “${commits[whole].says}”, had not begun to be written.`;
  return `${says} The next one, “${commits[whole].says}”, was being written. Recovery drops its ${torn} byte${torn === 1 ? '' : 's'}, so no half of it is left.`;
}

export function live(figure: HTMLElement) {
  const slider = figure.querySelector('input')!;
  const cells = [...figure.querySelectorAll<HTMLElement>('.bytes i')];
  let engine: Promise<Engine> | undefined;
  let commits: Commit[] = [];
  const load = () => (engine ??= fetch(figure.dataset.wasm!).then(start).then((it) => ((commits = it.accounts().commits), it)));

  const show = async () => {
    const at = slider.valueAsNumber;
    const it = await load();
    if (at !== slider.valueAsNumber) return;
    const { good, rows } = it.recover(at);
    cells.forEach((cell, i) => (cell.className = i < good ? 'kept' : i < at ? 'torn' : 'never'));
    figure.querySelector('output')!.textContent = String(at);
    const put = (who: string, value?: number) =>
      (figure.querySelector(`[data-who="${who}"]`)!.textContent = value === undefined ? '–' : String(value));
    put('Ada', rows.find((row) => row.name === 'Ada')?.balance);
    put('Bo', rows.find((row) => row.name === 'Bo')?.balance);
    put('all', rows.length ? rows.reduce((sum, row) => sum + row.balance, 0) : undefined);
    figure.querySelector('#cut-says')!.textContent = describe(commits, at, good);
  };

  slider.addEventListener('input', show);
  figure.querySelector('.bytes')!.addEventListener('click', (event) => {
    const i = cells.indexOf(event.target as HTMLElement);
    if (i >= 0) {
      slider.value = String(i + 1);
      show();
    }
  });
  // The engine is small, but it can still wait until someone is about to use it.
  figure.addEventListener('pointerenter', load, { once: true });
  slider.addEventListener('focus', load, { once: true });
}
