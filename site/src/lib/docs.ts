/** The pages of the documentation: their order, and their Markdown as HTML, as Markdown and as text to search. */
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { getCollection, type CollectionEntry } from 'astro:content';
import { parts } from '../content.config';
import corpus from '../../../proofs/results/corpus.json';
import checked from '../../../proofs/results/theorems.json';
import { all, code as verdict, count, parts as engine } from './facts';
import { isOpen, repository } from './repository';

export type Doc = CollectionEntry<'docs'>;

export const site = 'https://lemmadb.com';

export const docs = (await getCollection('docs')).sort((a, b) => a.data.order - b.data.order);
export const grouped = parts
  .map((part) => ({ part, pages: docs.filter((doc) => doc.data.part === part) }))
  .filter(({ pages }) => pages.length > 0);

const escaped = (text: string) => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');

/** What a page says as `{{name}}`, so that no number in it can go stale. */
const facts: Record<string, string> = {
  version: readFileSync('../Cargo.toml', 'utf8').match(/^version = "(.+)"$/m)![1],
  'lines of Rattle': count(all.rattle),
  'lines of proof': count(all.proof),
  'planted bugs': count(all.bugs),
  'proof seconds': String(checked.seconds),
  'definitions and theorems': count(checked.counts.declarations),
  'building the checker': readFileSync('../engine/tools/setup-checker.sh', 'utf8').match(/This (took .+ of memory)\./)![1],
  'proved code': verdict.short,
  'scripts compared': String(readdirSync('../tests/sql').filter((name) => name.endsWith('.sql')).length),
  'statements asked': count(corpus.counts.statements),
  'statements passed': count(corpus.counts.passed),
  ...Object.fromEntries(engine.map((it) => [`lines of ${it.name}`, count(it.rattle)])),
};

function fact(name: string): string {
  if (!(name in facts)) throw new Error(`no fact is called ${name}`);
  return facts[name];
}

/** The tasks of PROMPTS.md: what is missing, where the work is, and what to tell an agent. */
const tasks = existsSync('../PROMPTS.md') ? readFileSync('../PROMPTS.md', 'utf8') : '';
export const prompts = [...tasks.matchAll(/^\| \[(\d+)\]\(#.+?\) \| (.+?) \| (.+?) \|$/gm)].map(([, number, gap, where]) => {
  const text = tasks.match(new RegExp(`^## ${number}\\. .+\\n+\`\`\`text\\n([\\s\\S]*?)\\n\`\`\`$`, 'm'))![1];
  return { gap, where, text, html: escaped(gap).replace(/`(.+?)`/g, '<code>$1</code>') };
});

const fill = (text: string) => text.replace(/\{\{(.+?)\}\}/g, (_, name) => fact(name));

/** What a page says first if it needs the source, while only a few can read that */
export const waits = (doc: Doc) =>
  doc.data.source && !isOpen
    ? { before: 'This page needs the repository, which opens with version 0.1. Until then you can ', link: 'run LemmaDB in your browser', to: '/play' }
    : undefined;
/** A link to a private repository gives an error, so until it is public only the words of the link are left. */
const links = (text: string, link: RegExp) => (isOpen ? text : text.replace(link, '$1'));

// ---- For a reader

/** What a shell shows before you type: `$ `, `bank=> `, or `bank-> ` for the next line of a statement. */
export const prompt = /^(\$ |\w+[=\-(']\S?[>#] )/;

/** Code comes from Markdown escaped already. What you type and what you get look different, and comments are quiet. */
function code(language: string, text: string, terminal?: string): string {
  const quiet = (part: string) => `<span class="c">${part}</span>`;
  const shown = text.split('\n').map((line) => {
    if (language === 'console') {
      const [start] = line.replaceAll('&gt;', '>').match(prompt) ?? [];
      const typed = start && line.slice(escaped(start).length);
      return typed === undefined ? line && quiet(line) : `<span class="p">${escaped(start!)}</span>${typed}`;
    }
    const comment = { sql: /--.*$/, rust: /\/\/.*$/, antt: /--.*$/, sh: /(^|\s)#.*$/ }[language];
    return comment ? line.replace(comment, quiet) : line;
  });
  const name = terminal ? `<p>Terminal ${terminal}</p>` : '';
  // The button to copy lies over the end of the first line.
  const isLong = text.split('\n')[0].length > 64;
  return `<div class="code">${name}<pre data-language="${language}"${isLong ? ' class="long"' : ''}><code>${shown.join('\n')}</code></pre></div>`;
}

// The words behind the language are for scripts/check-docs.py, and `terminal=2` is for the reader too.
const fence = /^```([\w-]+)(?:.*?terminal=(\d))?.*\n[\s\S]*?^```$/gm;

/** A path or a long name may go on in the next line, but only after one of its parts. */
const breakable = (name: string) =>
  name.replace(/\S{21,}/g, (word) => word.replace(/(::|[/_.])(?=\w)/g, '$1<wbr>'));
/** In a table on a phone, shorter ones do so too, and a call after its bracket. */
const breakableCell = (name: string) =>
  name.replace(/\S{13,20}/g, (word) => word.replace(/(::|[/_(]|\.(?!\d))(?=[\w'])/g, '$1<wbr class="narrow">'));
/** A short word with a hyphen, such as --release, stays in one line. */
const whole = (name: string) =>
  name.replace(/(?<=^|\s)(?=[^\s<]*-)[^\s<]{1,14}(?=\s|$)/g, '<span class="whole">$&</span>');

/** The HTML of a page, cut where a figure belongs. A code block in the language `figure-NAME` stands for one. */
export function pieces(doc: Doc): (string | { figure: string })[] {
  // Astro keeps the pages that it has read, also those from before a change of its settings.
  if (doc.rendered!.html.includes('astro-code')) throw new Error('These are old pages. Run astro build --force.');
  const terminals = [...doc.body!.matchAll(fence)].map((it) => it[2]);
  const html = fill(doc.rendered!.html)
    .replace(/<pre><code(?: class="language-([\w-]+)")?>([\s\S]*?)\n?<\/code><\/pre>/g, (_, language, text) => {
      const terminal = terminals.shift();
      return language?.startsWith('figure-') ? `\0${language.slice(7)}\0` : code(language ?? 'text', text, terminal);
    })
    .replace(/<h([23]) id="([^"]+)">([\s\S]*?)<\/h\1>/g, (_, level, id, text) =>
      `<h${level} id="${id}">${text} <a class="self" href="#${id}" aria-label="Link to this section">§</a></h${level}>`)
    .replace(/(?<!<pre[^>]*>)<code>([^<]*)<\/code>/g, (_, name) => `<code>${breakable(name)}</code>`)
    .replace(/<td>.*?<\/td>/gs, (cell) => cell.replace(/<code>([^<]*)<\/code>/g, (_, name) => `<code>${breakableCell(name)}</code>`))
    .replace(/(?<!<pre[^>]*>)<code>(.*?)<\/code>/gs, (_, name) => `<code>${whole(name)}</code>`)
    .replaceAll('<table>', '<div class="scroll"><table>')
    .replaceAll('</table>', '</table></div>');
  return links(html, new RegExp(`<a href="${repository}[^"]*">([\\s\\S]*?)</a>`, 'g')).split('\0').map((piece, i) => (i % 2 ? { figure: piece } : piece));
}

// ---- For a program

/** The page as Markdown, with its title, and with links that work from anywhere. */
export function markdown(doc: Doc): string {
  const body = links(fill(doc.body!), new RegExp(`\\[([^\\]]+)\\]\\(${repository}[^)]*\\)`, 'g'))
    .replace('```figure-prompts\n```', () =>
      prompts.map((it) => `${it.gap} (${it.where}):\n\n\`\`\`text\n${it.text}\n\`\`\``).join('\n\n'))
    .replace(/^```([\w-]+)(?:.*?terminal=(\d))?.*$/gm, (_, language, terminal) =>
      (terminal ? `Terminal ${terminal}:\n\n` : '') + '```' + language.replace(/^figure-.*/, 'text'))
    .replaceAll('](#', `](/docs/${doc.id}#`)
    .replace(/\]\((\/[^)#]*)(#[^)]*)?\)/g, (_, path, place = '') =>
      `](${site}${path}${path.startsWith('/docs') ? '.md' : ''}${place})`);
  const wait = waits(doc);
  const first = wait ? `${wait.before}[${wait.link}](${site}${wait.to}).\n\n` : '';
  return `# ${doc.data.title}\n\n> ${doc.data.description}\n\n${first}${body.trim()}\n`;
}

export interface Section {
  page: string;
  heading: string;
  link: string;
  text: string;
}

/** Each section of each page without its markup, for the search. */
export function sections(): Section[] {
  return docs.flatMap((doc) => {
    const headings = doc.rendered!.metadata!.headings!.filter((it) => it.depth === 2 || it.depth === 3);
    // A figure isn't text, and a `#` in a code block is no heading.
    const body = fill(doc.body!)
      .replace('```figure-prompts\n```', () => prompts.map((it) => it.gap).join(' · '))
      .replace(/^```figure-[\s\S]*?^```$/gm, '')
      .replace(/^```[\s\S]*?^```$/gm, (block) => block.replace(/^#/gm, '\u200b#'));
    return body.split(/^#{2,3} .*$/m).map((text, i) => ({
      page: doc.data.title,
      heading: i ? headings[i - 1].text : '',
      link: `/docs/${doc.id}${i ? `#${headings[i - 1].slug}` : ''}`,
      text: `${i ? '' : doc.data.description} ${plain(text)}`.trim(),
    }));
  });
}

function plain(text: string): string {
  return text
    .replace(/^```.*$/gm, '')
    .replace(/^\|[ :|-]+\|$/gm, '')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/[`*\u200b]/g, '')
    .replace(/^\|\s*|\s*\|$/gm, '')
    .replace(/\s*\|\s*/g, ' · ')
    .replace(/\s+/g, ' ')
    .trim();
}
