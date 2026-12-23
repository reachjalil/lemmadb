import { type Play, type Status, start } from '../lib/play';
import { asked, print, prompt, text } from '../lib/print';
import { middle, steps } from '../lib/walk';

const page = document.querySelector<HTMLElement>('.play')!;
const find = <T extends Element>(name: string) => page.querySelector<T>(name)!;
const slider = find<HTMLInputElement>('.log input');
const needle = page.querySelector<HTMLElement>('.log-needle');
const killBtn = page.querySelector<HTMLButtonElement>('[data-does="kill"]');
const commitCount = page.querySelector<HTMLElement>('[data-commit-count]');
const targetBadge = page.querySelector<HTMLElement>('[data-target-session]');
const previewBox = page.querySelector<HTMLElement>('.walk .preview');
const previewCode = previewBox?.querySelector('code');
const dots = [...page.querySelectorAll<HTMLElement>('[data-step-dot]')];

const stateText: Record<Status, string> = {
  idle: 'idle',
  open: 'in transaction',
  failed: 'aborted',
};

const sessions = [...page.querySelectorAll<HTMLElement>('.session')].map((it) => ({
  el: it,
  badge: it.querySelector<HTMLElement>('[data-tx-state]')!,
  out: it.querySelector<HTMLElement>('.out')!,
  prompt: it.querySelector<HTMLElement>('form .prompt')!,
  form: it.querySelector('form')!,
  input: it.querySelector('textarea')!,
  status: 'idle' as Status,
  past: [] as string[],
  at: 0,
}));

let play: Play;
let next = 0;

function say(session: number, html: string) {
  const { out } = sessions[session];
  out.insertAdjacentHTML('beforeend', html);
  out.scrollTop = out.scrollHeight;
}

function put(session: number, status: Status) {
  sessions[session].status = status;
  sessions[session].el.dataset.state = status;
  sessions[session].badge.textContent = stateText[status];
  sessions[session].prompt.innerHTML = prompt(status);
}

function run(session: number, sql: string) {
  say(session, asked(sql, sessions[session].status));
  try {
    const said = play.run(session, sql);
    put(session, said.status);
    say(session, print(said, sql));
  } catch {
    // The database panicked. Its memory can't be trusted after that.
    const words = 'The database stopped. That is a bug in LemmaDB. Please send what you ran to hello@lemmadb.com, and load this page again to go on.';
    for (const n of [0, 1]) say(n, `<p class="killed">${words}</p>`);
    page.querySelectorAll('button').forEach((it) => (it.disabled = true));
    return;
  }
  draw();
}

/** The log as it is now, with what would be left of it if the program stopped where the slider is */
function draw(at?: number) {
  const ends = play.commits();
  const total = ends.at(-1) ?? 0;
  slider.max = String(total);
  if (at === undefined) slider.value = String((at = total));
  find('.log output').textContent = at.toLocaleString('en-US');
  find('.log .total').textContent = total.toLocaleString('en-US');
  if (commitCount) commitCount.textContent = `${ends.length} commit${ends.length === 1 ? '' : 's'}`;
  if (needle) {
    needle.style.left = total > 0 ? `${((at / total) * 100).toFixed(2)}%` : '0%';
    needle.hidden = total === 0;
  }
  if (killBtn) {
    killBtn.disabled = total === 0;
    killBtn.dataset.cutting = String(total > 0 && at < total);
  }
  if (ends.length === 0) {
    find('.commits').innerHTML = '<span class="empty-log">No committed bytes yet</span>';
    return;
  }
  const blocks = ends.map((end, i) => {
    const begin = ends[i - 1] ?? 0;
    const len = end - begin;
    const mid = Math.floor((begin + end) / 2);
    const piece = (from: number, to: number, kind: string) =>
      to > from ? `<i class="${kind}" style="flex-grow:${to - from}"></i>` : '';
    const inner = end <= at
      ? piece(begin, end, 'whole')
      : piece(begin, Math.max(begin, at), 'torn') + piece(Math.max(begin, at), end, 'never');
    const showLabel = len / total >= 0.08 ? `<span class="seg-label">C${i + 1}</span>` : '';
    return `<button type="button" class="seg-block" style="flex-grow:${len}" data-begin="${begin}" data-end="${end}" data-mid="${mid}" title="Commit ${i + 1}: bytes ${begin}–${end} (click to cut here)">${inner}${showLabel}</button>`;
  });
  find('.commits').innerHTML = blocks.join('');
}

function kill(at: number) {
  const before = play.commits().length;
  const { good, cut } = play.kill(at);
  const left = play.commits().length;
  const lost = before - left;
  const commits = (n: number) => `${n} commit${n === 1 ? '' : 's'}`;
  const words = cut
    ? `${commits(left)} came back. ${cut} byte${cut === 1 ? '' : 's'} of an unfinished one ${cut === 1 ? 'was' : 'were'} dropped.`
    : lost > 0
      ? `${commits(left)} came back, up to byte ${good}.`
      : `All ${commits(left)} came back.`;
  for (const n of [0, 1]) {
    put(n, 'idle');
    say(n, `<p class="killed">Killed, and started again. ${text(words)}</p>`);
  }
  find('.found').textContent = words;
  draw();
}

function show() {
  const step = steps[next];
  find('.walk h2').textContent = step ? `${next + 1}. ${step.title}` : 'Now it is yours';
  find('.walk .asks').textContent = step
    ? step.asks
    : 'Type SQL in either session, or cut the log somewhere else and see what comes back.';
  const stepBtn = find<HTMLButtonElement>('[data-does="step"]');
  stepBtn.hidden = !step;
  if (step) stepBtn.textContent = `Run step ${next + 1} of ${steps.length}`;
  if (targetBadge) {
    targetBadge.textContent = step
      ? `Session ${step.session === 0 ? 'A' : 'B'}${step.kills ? ' + Crash' : ''}`
      : 'Free play';
  }
  if (previewBox && previewCode) {
    if (step) {
      previewBox.hidden = false;
      previewCode.textContent = step.sql.join('\n');
    } else {
      previewBox.hidden = true;
      previewCode.textContent = '';
    }
  }
  dots.forEach((dot, i) => {
    dot.dataset.status = i < next ? 'done' : i === next ? 'current' : 'upcoming';
    if (i === next) dot.setAttribute('aria-current', 'step');
    else dot.removeAttribute('aria-current');
  });
}

function click(does: string) {
  if (does === 'step') {
    const step = steps[next++];
    for (const sql of step.sql) run(step.session, sql);
    if (step.kills) kill(middle(play.commits()));
    find('.shows').textContent = step.shows;
    show();
  } else if (does === 'again') {
    play.kill(0);
    next = 0;
    for (const n of [0, 1]) {
      sessions[n].out.textContent = '';
      put(n, 'idle');
    }
    find('.shows').textContent = '';
    find('.found').textContent = '';
    show();
    draw();
  } else {
    kill(slider.valueAsNumber);
  }
}

page.addEventListener('click', (event) => {
  const target = event.target as HTMLElement;
  const block = target.closest<HTMLButtonElement>('.seg-block');
  if (block && play) {
    const begin = Number(block.dataset.begin);
    const end = Number(block.dataset.end);
    const mid = Number(block.dataset.mid);
    const cur = slider.valueAsNumber;
    const at = cur > begin && cur < end ? end : mid;
    slider.value = String(at);
    draw(at);
    return;
  }
  const does = target.closest<HTMLElement>('[data-does]')?.dataset.does;
  if (does && play) click(does);
});
slider.addEventListener('input', () => draw(slider.valueAsNumber));

sessions.forEach((it, n) => {
  it.form.addEventListener('submit', (event) => {
    event.preventDefault();
    const sql = it.input.value.trim();
    if (!sql || !play) return;
    it.past.push(sql);
    it.at = it.past.length;
    it.input.value = '';
    run(n, sql);
  });
  it.input.addEventListener('keydown', (event) => {
    const { value, selectionStart } = it.input;
    const isFirst = !value.slice(0, selectionStart).includes('\n');
    const isLast = !value.slice(selectionStart).includes('\n');
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      it.form.requestSubmit();
    } else if ((event.key === 'ArrowUp' && isFirst && it.at > 0) || (event.key === 'ArrowDown' && isLast && it.at < it.past.length)) {
      event.preventDefault();
      it.at += event.key === 'ArrowUp' ? -1 : 1;
      it.input.value = it.past[it.at] ?? '';
    }
  });
});

show();
start(await fetch(page.dataset.wasm!)).then((it) => {
  play = it;
  page.querySelectorAll('button').forEach((button) => (button.disabled = false));
  draw();
}, () => (find('.walk .asks').textContent = 'This browser could not start the database. The steps are below, with the answers it gives.'));
