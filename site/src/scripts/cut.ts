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
  const slider = figure.querySelector<HTMLInputElement>('input[type="range"]')!;
  const cells = [...figure.querySelectorAll<HTMLElement>('.bytes i')];
  const segments = [...figure.querySelectorAll<HTMLButtonElement>('.tape .seg')];
  const needle = figure.querySelector<HTMLElement>('.needle');
  const summary = figure.querySelector<HTMLElement>('[data-summary]');
  const invariantWrap = figure.querySelector<HTMLElement>('.invariant');
  const invariantText = figure.querySelector<HTMLElement>('[data-invariant]');
  const prevBtn = figure.querySelector<HTMLButtonElement>('[data-step="-1"]');
  const nextBtn = figure.querySelector<HTMLButtonElement>('[data-step="1"]');
  const jumpBtns = [...figure.querySelectorAll<HTMLButtonElement>('[data-jump]')];
  const total = Number(figure.dataset.total || slider.max);
  let engine: Promise<Engine> | undefined;
  let commits: Commit[] = [];
  const load = () => (engine ??= fetch(figure.dataset.wasm!).then(start).then((it) => ((commits = it.accounts().commits), it)));

  const syncButtons = (at: number) => {
    if (prevBtn) prevBtn.disabled = at <= 0;
    if (nextBtn) nextBtn.disabled = at >= total;
    jumpBtns.forEach((btn) => btn.setAttribute('aria-pressed', String(Number(btn.dataset.jump) === at)));
  };

  const setAt = (next: number) => {
    const clamped = Math.max(0, Math.min(total, Math.round(next)));
    slider.value = String(clamped);
    show();
  };

  const show = async () => {
    const at = slider.valueAsNumber;
    syncButtons(at);
    const it = await load();
    if (at !== slider.valueAsNumber) return;
    const { good, rows } = it.recover(at);
    cells.forEach((cell, i) => {
      cell.className = i < good ? 'kept' : i < at ? 'torn' : 'never';
      if (i === at - 1) cell.dataset.cut = 'true';
      else delete cell.dataset.cut;
    });
    segments.forEach((seg) => {
      const startByte = Number(seg.dataset.start);
      const endByte = Number(seg.dataset.end);
      const state = endByte <= good ? 'kept' : startByte < at ? 'torn' : 'never';
      seg.className = `seg ${state}`;
    });
    if (needle) needle.style.left = `${((at / total) * 100).toFixed(3)}%`;
    figure.querySelector('output')!.textContent = String(at);
    const put = (who: string, value?: number) =>
      (figure.querySelector(`[data-who="${who}"]`)!.textContent = value === undefined ? '–' : String(value));
    const ada = rows.find((row) => row.name === 'Ada')?.balance;
    const bo = rows.find((row) => row.name === 'Bo')?.balance;
    const sum = rows.length ? rows.reduce((acc, row) => acc + row.balance, 0) : undefined;
    put('Ada', ada);
    put('Bo', bo);
    put('all', sum);
    if (invariantWrap && invariantText) {
      invariantWrap.dataset.state = sum !== undefined ? 'ok' : 'empty';
      invariantText.textContent = sum !== undefined ? `Total conserved (${sum})` : 'No accounts committed yet';
    }
    if (summary) {
      const whole = commits.filter((c) => c.end <= good).length;
      const torn = at - good;
      summary.textContent =
        `${whole} of ${commits.length} commits intact` +
        (torn > 0 ? ` · ${torn} torn byte${torn === 1 ? '' : 's'} discarded` : ' · 0 torn bytes');
    }
    figure.querySelector('#cut-says')!.textContent = describe(commits, at, good);
  };

  slider.addEventListener('input', show);
  figure.querySelector('.bytes')!.addEventListener('click', (event) => {
    const i = cells.indexOf(event.target as HTMLElement);
    if (i >= 0) setAt(i + 1);
  });
  figure.addEventListener('click', (event) => {
    const target = event.target as HTMLElement;
    const seg = target.closest<HTMLButtonElement>('.seg');
    if (seg) {
      const startByte = Number(seg.dataset.start);
      const endByte = Number(seg.dataset.end);
      const mid = Number(seg.dataset.mid);
      const cur = slider.valueAsNumber;
      setAt(cur > startByte && cur < endByte ? endByte : mid);
      return;
    }
    const jump = target.closest<HTMLButtonElement>('[data-jump]');
    if (jump) {
      setAt(Number(jump.dataset.jump));
      return;
    }
    const step = target.closest<HTMLButtonElement>('[data-step]');
    if (step) {
      setAt(slider.valueAsNumber + Number(step.dataset.step));
    }
  });
  syncButtons(slider.valueAsNumber);
  // The engine is small, but it can still wait until someone is about to use it.
  figure.addEventListener('pointerenter', load, { once: true });
  slider.addEventListener('focus', load, { once: true });
}
