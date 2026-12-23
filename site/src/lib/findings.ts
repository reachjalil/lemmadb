/** What seven readers found on 22 December 2026, and what became of each. The data is in data/findings.json,
 *  and this checks it as the site is built, the same way that lib/results.ts checks the claims. */
import data from '../data/findings.json';
import { docs } from './docs';
import { repository } from './repository';

export type Place = 'engine' | 'maths' | 'sql' | 'files' | 'protocol' | 'shell' | 'tests' | 'texts';
export type Bad = 'lost' | 'wrong' | 'stops' | 'slow' | 'fails' | 'untrue' | 'untidy';
export type Fate = 'repaired' | 'part' | 'written' | 'open';

export interface Finding {
  id: string;
  found: string[];
  place: Place;
  bad: Bad;
  what: string;
  who: string;
  where: string[];
  fate: Fate;
  commits: string[];
  page: string | null;
  left: string | null;
}

/** The order in which this page goes through the places: the engine first, since that is what the note is about. */
export const places: Record<Place, string> = {
  engine: 'The engine',
  maths: 'Claims about its theorems',
  sql: 'SQL',
  files: 'The files',
  protocol: 'The protocol and the server',
  shell: 'The shell and the command line',
  tests: 'Tests and tools',
  texts: 'The texts',
};

/** From the worst to the least, which is also the order of the shades in the picture. */
export const bads: Record<Bad, string> = {
  lost: 'Lost or mixed-up data',
  wrong: 'A wrong answer',
  stops: 'Stopped or hung everybody',
  slow: 'Slow, or took too much memory',
  fails: 'Refused or failed where it should work',
  untrue: 'Untrue, or left something out',
  untidy: 'Untidy, or not tested',
};

/** How much of the ink each keeps, in even steps from the worst to the least. The two lightest have a contrast of only
 *  2 and 3 to 1 with the page, so nothing may be said by a shade alone. The words under each bar say it too. */
export const shade: Record<Bad, string> = {
  lost: '100%',
  wrong: '88%',
  stops: '76%',
  slow: '64%',
  fails: '52%',
  untrue: '41%',
  untidy: '30%',
};

export const fates: Record<Fate, string> = {
  repaired: 'Repaired',
  part: 'Repaired in part',
  written: 'Written down as a limit',
  open: 'Still open',
};

const rank = (list: readonly string[], it: string) => {
  const at = list.indexOf(it);
  if (at < 0) throw new Error(`findings.json has "${it}", which the site doesn't know`);
  return at;
};

export const all = data.findings as Finding[];

// ---- Checks, in the way that lib/results.ts checks the claims

const byBase = new Map<number, string[]>();
for (const it of all) {
  rank(Object.keys(places), it.place);
  rank(Object.keys(bads), it.bad);
  rank(Object.keys(fates), it.fate);
  if (it.commits.some((sha) => !/^[0-9a-f]{7,40}$/.test(sha))) throw new Error(`${it.id} has a commit that isn't a commit`);
  for (const token of it.found) {
    const [, number, letter] = /^(\d+)([a-z]?)$/.exec(token) ?? [];
    if (!number) throw new Error(`${it.id} has "${token}" among its numbers`);
    const n = Number(number);
    if (n < 1 || n > 93) throw new Error(`${it.id} has the number ${n}, which isn't one of the 93`);
    const letters = byBase.get(n) ?? [];
    if (letters.includes(letter)) throw new Error(`${n}${letter} is used twice in findings.json`);
    letters.push(letter);
    byBase.set(n, letters);
  }
}
for (let n = 1; n <= 93; n++) if (!byBase.has(n)) throw new Error(`Finding ${n} of the 93 isn't in findings.json`);

const doc = (path: string) => docs.find((it) => it.id === path.replace(/^\/docs\//, '').replace(/#.*$/, ''));
for (const it of all) {
  if (!it.page) continue;
  const page = doc(it.page);
  if (!page) throw new Error(`${it.id} names the page ${it.page}, which doesn't exist`);
  const hash = it.page.split('#')[1];
  if (hash && !page.rendered!.metadata!.headings!.some((h) => h.slug === hash)) {
    throw new Error(`${it.id} names ${it.page}, but that page has no such heading`);
  }
}

// ---- For the note and its picture

/** All, in the order of the picture: by place, then from worst to least. */
export const inOrder = [...all].sort((a, b) => rank(Object.keys(places), a.place) - rank(Object.keys(places), b.place) || rank(Object.keys(bads), a.bad) - rank(Object.keys(bads), b.bad));

export const byPlace = (Object.keys(places) as Place[]).map((place) => ({
  place,
  name: places[place],
  items: inOrder.filter((it) => it.place === place),
}));

/** How many of a kind are in the ordinary Rust around the engine */
const inRust = (bad: Bad) => all.filter((it) => it.bad === bad && ['sql', 'files', 'protocol', 'shell'].includes(it.place)).length;

export const count = {
  all: all.length,
  found: 93,
  repaired: all.filter((it) => it.fate === 'repaired').length,
  part: all.filter((it) => it.fate === 'part').length,
  written: all.filter((it) => it.fate === 'written').length,
  open: all.filter((it) => it.fate === 'open').length,
  lost: all.filter((it) => it.bad === 'lost').length,
  wrong: all.filter((it) => it.bad === 'wrong').length,
  wrongInRust: inRust('wrong'),
  engine: all.filter((it) => it.place === 'engine').length,
  engineStops: all.filter((it) => it.place === 'engine' && it.bad === 'stops').length,
};
// The note says that all lost data and all wrong answers but one are from the Rust around the engine.
if (inRust('lost') !== count.lost || inRust('wrong') !== count.wrong - 1) {
  throw new Error('findings.json has lost data or a wrong answer in another place than the note says');
}

/** The base number of a token such as "28a", and which reader's range it falls into. */
const readerOf = (token: string) => {
  const number = Number(/^\d+/.exec(token)![0]);
  return data.readers.find(({ findings: [from, to] }) => number >= from && number <= to)!.subject;
};

/** Of the readers who reported parts of a finding, how many different ones. A finding can have two numbers from one
 *  reader, when that reader's report had more than one part, so this isn't the length of `found`. */
export const foundBy = (it: Finding) => new Set(it.found.map(readerOf)).size;

/** Where we looked up what is still open */
export const checkedAt = data.commit;
/** Lines of code without empty ones and comments, at the commit that four of the seven read */
export const lines = { commit: data.lines.commit, engine: data.lines.engine.toLocaleString('en-US'), around: data.lines.around.toLocaleString('en-US') };

/** A link to an entry of the list, for the text above it */
export const entry = (id: string) => {
  if (!all.some((it) => it.id === id)) throw new Error(`The note names the entry ${id}, which findings.json doesn't have`);
  return `#${id}`;
};

/** A link to a commit on GitHub, by its short name */
export const commitUrl = (sha: string) => `${repository}/commit/${sha}`;
