/** What the documentation can do with JavaScript: search, copy code, and scroll wide code by keyboard. */
import type { Section } from '../lib/docs';

// ---- Copying

/** What someone typed, without the prompts and the answers. Other code is copied whole. */
function typed(pre: HTMLElement): string {
  if (!pre.querySelector('.p')) return pre.innerText;
  const lines = pre.querySelector('code')!.innerHTML.split('\n').filter((line) => line.startsWith('<span class="p">'));
  const reader = document.createElement('div');
  reader.innerHTML = lines.map((line) => line.replace(/^.*?<\/span>/, '')).join('\n');
  return reader.textContent!;
}

function addCopy(to: HTMLElement, what: string, text: () => string) {
  const button = document.createElement('button');
  button.type = 'button';
  const say = (word: string) => {
    button.textContent = word;
    button.setAttribute('aria-label', `${word} ${what}`);
  };
  say('Copy');
  button.addEventListener('click', async () => {
    // A browser inside another app may refuse.
    say(await navigator.clipboard.writeText(text()).then(() => 'Copied', () => 'Not copied'));
    setTimeout(say, 1500, 'Copy');
  });
  to.append(button);
}

// A theorem and what a program printed are there to be read.
for (const block of document.querySelectorAll<HTMLElement>('.code:not(:has([data-language="antt"], [data-language="text"]))')) {
  addCopy(block, 'this code', () => typed(block.querySelector('pre')!));
}
for (const task of document.querySelectorAll<HTMLElement>('.prompts li')) {
  const [name, text] = ['summary', 'code'].map((it) => task.querySelector(`details > ${it}, details > pre > ${it}`)!.textContent!);
  addCopy(task, `the task “${name.trim()}”`, () => text);
}

// Only what is too wide has to be reached by keyboard.
const reach = () => {
  for (const wide of document.querySelectorAll<HTMLElement>('.code pre, .scroll')) {
    if (wide.scrollWidth > wide.clientWidth) wide.tabIndex = 0;
    else wide.removeAttribute('tabindex');
  }
};
reach();
addEventListener('resize', reach);

// ---- Searching

const form = document.querySelector<HTMLFormElement>('.search')!;
const input = form.querySelector('input')!;
const found = document.querySelector<HTMLElement>('#found')!;
const page = [...found.parentElement!.children].filter((it) => it !== found) as HTMLElement[];
let loading: Promise<Section[]> | undefined;
const load = () => (loading ??= fetch('/docs/search.json').then((answer) => answer.json()));

/** A place in a heading counts for more than one in the text. A section has to have every word. */
function worth(it: Section, words: string[]): number {
  let sum = 0;
  for (const word of words) {
    const here = [it.heading, it.page, it.text].map((text) => text.toLowerCase().indexOf(word));
    if (here.every((at) => at < 0)) return 0;
    sum += (here[0] >= 0 ? 8 : 0) + (here[1] >= 0 ? 4 : 0) + (here[2] >= 0 ? 1 + 1 / (1 + here[2]) : 0);
  }
  return sum;
}

/** A part of the text around the first word that it has, with each word marked. */
function excerpt(text: string, words: string[]): DocumentFragment {
  const lower = text.toLowerCase();
  const first = Math.min(...words.map((word) => lower.indexOf(word)).filter((at) => at >= 0), text.length);
  const from = first > 60 && first < text.length ? text.indexOf(' ', first - 60) + 1 : 0;
  const part = text.slice(from, from + 170).replace(text.length > from + 170 ? /\s\S*$/ : /$/, '');
  const marks = new RegExp(`(${words.map((word) => word.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})`, 'gi');
  const out = document.createDocumentFragment();
  if (from) out.append('… ');
  part.split(marks).forEach((piece, i) => {
    if (i % 2) out.append(Object.assign(document.createElement('mark'), { textContent: piece }));
    else out.append(piece);
  });
  if (from + 170 < text.length) out.append(' …');
  return out;
}

async function search() {
  const words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
  const all = words.length ? await load() : [];
  if (words.join() !== input.value.toLowerCase().split(/\s+/).filter(Boolean).join()) return;
  const best = all
    .map((it) => ({ it, worth: worth(it, words) }))
    .filter((it) => it.worth > 0)
    .sort((a, b) => b.worth - a.worth)
    .slice(0, 12);
  const list = document.createElement('ul');
  for (const { it } of best) {
    const link = Object.assign(document.createElement('a'), { href: it.link });
    link.append(it.heading ? `${it.page}: ${it.heading}` : it.page);
    link.addEventListener('click', () => show(false));
    const text = document.createElement('p');
    text.append(excerpt(it.text, words));
    const row = document.createElement('li');
    row.append(link, text);
    list.append(row);
  }
  const says = best.length === 0 ? 'Nothing found' : best.length === 1 ? 'One place' : `${best.length} places`;
  found.replaceChildren(Object.assign(document.createElement('h2'), { textContent: says }), ...(best.length ? [list] : []));
  show(words.length > 0);
}

/** The places take the place of the page while there is something to search for. */
function show(on: boolean) {
  found.hidden = !on;
  for (const part of page) part.hidden = on;
  if (!on) reach();
}

form.hidden = false;
input.addEventListener('focus', load, { once: true });
input.addEventListener('input', search);
form.addEventListener('submit', (event) => {
  event.preventDefault();
  found.querySelector('a')?.click();
});
addEventListener('keydown', (event) => {
  const writing = (event.target as HTMLElement).closest('input, textarea');
  if (event.key === '/' && !writing && !event.metaKey && !event.ctrlKey) {
    event.preventDefault();
    input.focus();
  } else if (event.key === 'Escape' && !found.hidden) {
    input.value = '';
    input.focus();
    show(false);
  } else if ((event.key === 'ArrowDown' || event.key === 'ArrowUp') && !found.hidden) {
    const stops = [input, ...found.querySelectorAll('a')];
    const at = stops.indexOf(document.activeElement as HTMLInputElement);
    if (at < 0) return;
    event.preventDefault();
    stops[at + (event.key === 'ArrowDown' ? 1 : -1)]?.focus();
  }
});
