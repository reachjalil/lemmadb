// Makes the pictures that others show of us: public/cards/NAME.png, 1200 by 630, for a link to a page,
// and the icons. What each picture says goes to src/data/cards.json.
//
// usage: node scripts/cards.mjs [NAME ...]        after "npm run engine"
//        node scripts/cards.mjs --check           names the pictures that show something older than the pages
//
// Each picture is a page of its own, set in the site's fonts and colors. What it shows comes from the
// repository: the engine writes the log's bytes while this runs. A local Chrome takes the pictures, and
// CHROME names another one. sharp, which comes with Astro, makes the files small.
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import sharp from 'sharp';
import temml from 'temml';
import { projects } from '../src/data/databases.ts';
import { start } from '../src/lib/engine.ts';
import { start as open } from '../src/lib/play.ts';

const site = fileURLToPath(new URL('..', import.meta.url));
process.chdir(site); // What reads the results looks for them from here.
const { claims, day, labels, sample } = await import('../src/lib/results.ts');
const { code } = await import('../src/lib/facts.ts');
const { faster, latest, pairs, slower, work } = await import('../src/lib/benchmarks.ts');
const chrome = process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const wide = 1200;
const high = 630;

/** The log of Figure 1, stopped at the same byte. */
async function home() {
  const engine = await start(readFileSync(join(site, 'src/engine.wasm')));
  const { bytes, commits } = engine.accounts();
  const at = 190;
  const { good } = engine.recover(at);
  const commit = (byte) => commits.findIndex((it) => byte < it.end);
  const cells = bytes.map((byte, i) => {
    const state = i < good ? `kept c${commit(i) % 2}` : i < at ? 'torn' : 'never';
    return `<i class="${state}">${byte.toString(16).padStart(2, '0')}</i>`;
  });
  const title = readFileSync(join(site, 'src/pages/index.astro'), 'utf8').match(/<h1>(.+?)<\/h1>/)[1];
  const whole = commits.filter((it) => it.end <= at).length;
  return {
    says: `${title}. Under it are the bytes of a log that stopped at byte ${at}: ${whole} commits are whole, and the next one is torn.`,
    // Where a picture calls LemmaDB compatible, it says how far.
    status: 'Research preview. PostgreSQL’s protocol, part of its SQL',
    body: `
      <h1${title.length > 72 ? ' class="long"' : ''}>${title}</h1>
      <div class="bytes">${cells.join('')}</div>`,
    foot: `A log stopped at byte ${at}. The commits that are whole come back.`,
  };
}

/** Every claim as a mark, by what stands behind it. The empty row belongs to it. */
function proofs() {
  const rows = Object.entries(labels).map(([label, [name, box]]) => ({ name, box, many: claims.filter((it) => it.label === label).length }));
  // A row has room for 846 pixels, and a mark takes 13. All rows have the same gaps, so that one can compare their lengths.
  const most = Math.max(...rows.map((it) => it.many));
  const gap = Math.min(7, Math.floor((846 - 13.1 * most) / (most - 1)));
  return {
    says: `What is proved, and what is only tested. One mark for each claim: ${rows.map((it) => `${it.name.toLowerCase()} ${it.many || 'none'}`).join(', ')}.`,
    body: `
      <h1>What is proved,<br>and what is only tested</h1>
      <dl style="--gap: ${gap}px">${rows.map((it) => `<dt>${it.name}</dt><dd>${`<i class="${it.box}"></i>`.repeat(it.many) || 'none yet'}</dd>`).join('')}</dl>`,
    foot: 'One mark for each claim that the page lists.',
  };
}

/** LemmaDB's speed as a multiple of the others', with a mark for each number of clients, as Figure 1 of the page has it */
function benchmarks() {
  const far = Math.ceil(Math.max(1, ...pairs.map((it) => Math.abs(Math.log2(it.ratio)))));
  const at = (doublings) => `left: ${(50 + (doublings / far) * 48).toFixed(1)}%`;
  const others = [...new Set(pairs.map((it) => it.other.database))];
  const clients = [...new Set(pairs.map((it) => it.mine.clients))].sort((a, b) => a - b);
  const mark = (it) => `<i class="n${clients.indexOf(it.mine.clients)}" style="${at(Math.log2(it.ratio))}"></i>`;
  const lines = Array.from({ length: 2 * far + 1 }, (_, i) => `<u${i === far ? ' class="middle"' : ''} style="${at(i - far)}"></u>`).join('');
  const rows = Object.entries(work).map(([kind, [name]]) =>
    `<span>${name}</span>${others.map((other) => `<p>${lines}${pairs.filter((it) => it.mine.work === kind && it.other.database === other).map(mark).join('')}</p>`).join('')}`);
  return {
    says: `Speed and size, beside PostgreSQL and SQLite. On ${day(latest.started)} LemmaDB did more in a second than the other database in ${faster.length} of ` +
      `${pairs.length} comparisons, and less in ${slower.length}.`,
    body: `
      <h1>Speed and size, beside<br>PostgreSQL and SQLite</h1>
      <div class="versus"><small>${clients.map((n, i) => `<i class="n${i}"></i> ${n} ${n === 1 ? 'client' : 'clients'}`).join(' &nbsp;')}</small>${others.map((it) => `<b>Beside ${it}</b>`).join('')}${rows.join('')}</div>`,
    foot: 'Left of the middle LemmaDB is slower. From line to line its speed doubles.',
  };
}

/** Two sessions of the database, with what it answers. B is in a REPEATABLE READ transaction, and has looked before. */
async function play() {
  const database = await open(readFileSync(join(site, 'src/play.wasm')));
  const look = 'SELECT * FROM account;';
  const said = [[], []];
  const run = (session, sql, shown = true) => {
    const { answers: [it], error } = database.run(session, sql);
    if (error) throw new Error(`${sql} ${error.message}`);
    if (!shown) return;
    const table = it.columns && [it.columns.map(([name]) => name), ...it.rows].map(([name, balance]) => `<tr><td>${name}</td><td>${balance}</td></tr>`).join('');
    said[session].push(`<pre>${sql}</pre>${table ? `<table>${table}</table>` : ''}`);
  };
  run(0, 'CREATE TABLE account (name text PRIMARY KEY, balance int)', false);
  run(0, "INSERT INTO account VALUES ('Ada', 100), ('Bo', 0)", false);
  run(1, 'BEGIN ISOLATION LEVEL REPEATABLE READ', false);
  run(1, look, false);
  run(0, 'BEGIN;', false);
  run(0, "UPDATE account SET balance = balance - 30 WHERE name = 'Ada'", false);
  run(0, "UPDATE account SET balance = balance + 30 WHERE name = 'Bo'", false);
  run(0, 'COMMIT;');
  run(0, look);
  run(1, look);
  return {
    says: 'The whole database, in your browser. Session A has moved 30 from Ada to Bo, and reads what is there now. Session B is in an older transaction, and still reads what was there before.',
    body: `
      <h1>The whole database,<br>in your browser</h1>
      <div class="sessions">${said.map((it, i) => `<section><h2>Session ${'AB'[i]}</h2>${it.join('')}</section>`).join('')}</div>`,
    foot: 'A moved 30 and committed. B’s transaction still reads what it saw before.',
  };
}

/** The theorem about recovery, as the paper sets it */
async function paper() {
  const formula = temml.renderToString(
    String.raw`\mathrm{committed}(\mathrm{recover}(\mathrm{log}(D))) = \mathrm{committed}(D)`, { displayMode: true, throwOnError: true });
  return {
    says: 'A small database core with machine-checked proofs. Under it is a theorem: what recovery makes of the log of a database D has the same committed rows as D.',
    body: `
      <h1>A small database core with<br>machine-checked proofs</h1>
      <div class="formula">${formula}<span class="box"></span></div>`,
    foot: 'A paper: how it works, and what is proved about it.',
  };
}

/** What a text says about itself in its first lines */
const about = (path) => Object.fromEntries([...readFileSync(join(site, path), 'utf8').split('\n---\n')[0].matchAll(/^(\w+): (.+)$/gm)].map((it) => it.slice(1)));

/** The pages of the documentation, by part */
function docs() {
  const pages = readdirSync(join(site, 'src/content/docs')).map((file) => about(`src/content/docs/${file}`)).sort((a, b) => a.order - b.order);
  const parts = [...new Set(pages.map((it) => it.part))].map((part) => ({ part, titles: pages.filter((it) => it.part === part).map((it) => it.title) }));
  return {
    says: `Documentation. ${parts.map((it) => `${it.part}: ${it.titles.join(', ')}`).join('. ')}.`,
    body: `
      <h1>Documentation</h1>
      <div class="contents">${parts.map((it) => `<section><h2>${it.part}</h2>${it.titles.map((title) => `<p>${title}</p>`).join('')}</section>`).join('')}</div>`,
    foot: 'Install it, use it, check its proofs and change it.',
  };
}

/** The databases in Rattle, each with what it is */
const databases = () => ({
  says: `Databases in Rattle. ${projects.map((it) => `${it.name}: ${it.short}`).join('. ')}.`,
  body: `
    <h1>Databases in Rattle</h1>
    <div class="contents many">${projects.map((it) => `<section><h2>${it.name}</h2><p>${it.short}</p></section>`).join('')}</div>`,
  foot: 'What is proved about each one, and what is tested.',
});

/** The title of a note, and what it is about */
const note = (name) => () => {
  const { title, description } = about(`src/pages/notes/${name}.mdx`);
  return { says: `${title}. ${description}`, body: `<div class="note"><h1>${title}</h1><p>${description}</p></div>`, foot: 'A note' };
};
const notes = readdirSync(join(site, 'src/pages/notes')).filter((it) => it.endsWith('.mdx')).map((it) => it.slice(0, -4));

const cards = { home, proofs, play, paper, 'databases-in-rattle': databases, ...(latest && !sample && { benchmarks }), ...(existsSync(join(site, 'src/content/docs')) && { docs }), ...Object.fromEntries(notes.map((name) => [name, note(name)])) };

const page = ({ status = 'Research preview', body, foot }) => `<!doctype html>
<meta charset="utf-8">
<link rel="stylesheet" href="${pathToFileURL(join(site, 'src/styles/site.css'))}">
<style>
  :root { color-scheme: light; }
  html { font-size: 18px; }
  body { width: ${wide}px; height: ${high}px; padding: 50px 62px 46px; overflow: hidden; display: flex; flex-direction: column; justify-content: space-between; }
  header, footer { display: flex; justify-content: space-between; align-items: baseline; }
  header { font-size: 37px; font-weight: 500; letter-spacing: -0.01em; }
  header small, footer { font-size: 25px; line-height: 1.3; font-weight: 400; letter-spacing: 0; color: var(--soft); }
  footer span:last-child { color: var(--ink); font-weight: 500; }
  h1 { font-size: 65px; line-height: 1.12; text-wrap: balance; }
  h1.long { font-size: 53px; line-height: 1.17; }
  /* 344 bytes are 8 rows of 43. */
  .bytes { display: grid; grid-template-columns: repeat(43, 25px); font: 15px/29px var(--mono); }
  .bytes i { font-style: normal; text-align: center; }
  .kept { background: var(--proof-wash); color: var(--proof); }
  .kept.c1 { background: color-mix(in oklab, var(--proof-wash), var(--proof) 14%); }
  .torn { background: var(--lost-wash); color: var(--lost); }
  .never { color: var(--soft); opacity: 0.42; }
  dl { display: grid; grid-template-columns: 230px 1fr; font-size: 25px; line-height: 1.5; }
  .sessions { display: grid; grid-template-columns: 1fr 1fr; gap: 62px; font: 25px/1.36 var(--mono); }
  .sessions h2 { font: 500 25px/1.3 var(--text); padding-bottom: 7px; border-bottom: 1px solid var(--ink); margin-bottom: 11px; }
  .sessions pre { background: none; padding: 0; font: inherit; }
  .sessions table { width: auto; color: var(--soft); }
  .sessions tr:not(:first-child) { color: var(--ink); }
  .sessions td { padding: 0 38px 0 0; border: 0; }
  .sessions td + td { text-align: right; }
  .formula { font-size: 47px; display: flex; align-items: center; justify-content: space-between; border-block: 1px solid var(--line); padding: 34px 0; }
  .formula .box { font-size: 40px; }
  .contents { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 45px; font-size: 26px; line-height: 1.25; }
  .contents h2 { font-size: 26px; padding-bottom: 10px; border-bottom: 1px solid var(--ink); margin-bottom: 14px; }
  .contents p { margin-top: 11px; }
  .contents.many { gap: 26px 45px; font-size: 22px; }
  .contents.many :is(h2, p) { padding: 0; border: 0; margin: 0; }
  .note { border-block: 1px solid var(--line); padding: 40px 0 38px; }
  .note p { font-size: 31px; line-height: 1.4; color: var(--soft); margin-top: 20px; max-width: 28em; text-wrap: balance; }
  .versus { display: grid; grid-template-columns: 250px 1fr 1fr; gap: 0 56px; font-size: 25px; line-height: 46px; }
  .versus b { font-weight: 500; border-bottom: 1px solid var(--ink); text-align: center; }
  .versus p { position: relative; }
  .versus u { position: absolute; top: 0; bottom: 0; width: 1px; background: var(--line); }
  .versus u.middle { background: var(--ink); }
  .versus small { font-size: 23px; line-height: 1; align-self: end; padding-bottom: 13px; color: var(--soft); white-space: nowrap; }
  .n0, .n1 { width: 17px; height: 17px; border: 3px solid var(--ink); border-radius: 50%; background: var(--paper); display: inline-block; }
  .n1 { background: var(--ink); }
  .versus p i { position: absolute; top: 50%; transform: translate(-50%, -50%); }
  dd { margin: 0; display: flex; align-items: center; gap: var(--gap); font-size: 21px; white-space: nowrap; }
</style>
<header><span>LemmaDB <span class="${code.all ? 'box full' : 'box'}"></span></span><small>${status}</small></header>
${body}
<footer><span>${foot}</span><span>lemmadb.com</span></footer>`;

const wordsFile = join(site, 'src/data/cards.json');
const words = existsSync(wordsFile) ? JSON.parse(readFileSync(wordsFile, 'utf8')) : {};
const folder = mkdtempSync(join(tmpdir(), 'lemmadb-cards-'));
mkdirSync(join(site, 'public/cards'), { recursive: true });

async function print(name) {
  const html = join(folder, `${name}.html`);
  const shot = join(folder, `${name}.png`);
  const card = await cards[name]();
  writeFileSync(html, page(card));
  const run = spawnSync(chrome, [
    '--headless=new', '--hide-scrollbars', '--force-device-scale-factor=1', '--allow-file-access-from-files',
    '--no-first-run', '--disable-default-apps', '--disable-extensions', '--disable-background-networking',
    '--virtual-time-budget=3000', `--user-data-dir=${join(folder, 'profile')}`,
    `--window-size=${wide},${high}`, `--screenshot=${shot}`, pathToFileURL(html).href,
  ], { encoding: 'utf8' });
  // A busy machine can make Chrome fail while it closes, after the picture is written.
  if (!existsSync(shot)) throw new Error(`Chrome gave no picture of ${name}: ${run.error ?? run.stderr}`);
  const file = `public/cards/${name}.png`;
  const { width, height, size } = await sharp(shot).png({ palette: true, effort: 10 }).toFile(join(site, file));
  if (width !== wide || height !== high) throw new Error(`${name} is ${width} by ${height}`);
  words[name] = card.says;
  console.log(file, size);
}

/** Our mark as a square picture: a tombstone, which is full once the Rattle compiler has accepted the whole engine.
 *  `edge` is the empty space around it, in parts of 32. */
const green = '#0a6b4b';
const mark = (size, edge, background) => sharp(Buffer.from(
  `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 32 32">
    <rect width="32" height="32" fill="${background}"/>
    <rect x="${edge + 2}" y="${edge + 2}" width="${28 - 2 * edge}" height="${28 - 2 * edge}" fill="${code.all ? green : 'none'}" stroke="${green}" stroke-width="4"/>
  </svg>`)).png({ palette: true });

async function icons() {
  const drawn = (color) => (code.all ? `fill:${color};stroke:${color}` : `fill:none;stroke:${color}`);
  writeFileSync(join(site, 'public/favicon.svg'),
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><style>rect{${drawn(green)}}@media(prefers-color-scheme:dark){rect{${drawn('#5fcfa4')}}}</style><rect x="6" y="6" width="20" height="20" stroke-width="4"/></svg>\n`);
  await mark(180, 6, '#ffffff').toFile(join(site, 'public/apple-touch-icon.png'));
  // An .ico file is a short list of pictures, and a picture in it may be a PNG.
  const png = await mark(32, 3, 'none').toBuffer();
  const head = Buffer.alloc(22);
  head.writeUInt16LE(1, 2); // icons
  head.writeUInt16LE(1, 4); // one of them
  head.writeUInt8(32, 6);
  head.writeUInt8(32, 7);
  head.writeUInt16LE(1, 10); // color planes
  head.writeUInt16LE(32, 12); // bits for each pixel
  head.writeUInt32LE(png.length, 14);
  head.writeUInt32LE(head.length, 18);
  writeFileSync(join(site, 'public/favicon.ico'), Buffer.concat([head, png]));
}

const names = process.argv.slice(2);
try {
  if (names[0] === '--check') {
    for (const [name, card] of Object.entries(cards)) {
      if ((await card()).says === words[name]) continue;
      console.log(`public/cards/${name}.png shows something older. To make it again: node scripts/cards.mjs ${name}`);
      process.exitCode = 1;
    }
  } else {
    for (const name of names.length ? names : Object.keys(cards)) await print(name);
    if (!names.length) await icons();
    writeFileSync(wordsFile, `${JSON.stringify(words, null, 2)}\n`);
  }
} finally {
  rmSync(folder, { recursive: true, force: true });
}
