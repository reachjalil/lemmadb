// Makes the pictures that others show of us: public/cards/NAME.png, 1200 by 630, for a link to a page,
// and the icons for browsers that can't draw favicon.svg.
//
// usage: node scripts/cards.mjs [NAME ...]        after "npm run engine"
//
// Each picture is a page of its own, set in the site's fonts and colors. What it shows comes from the
// repository: the engine writes the log's bytes while this runs. A local Chrome takes the pictures, and
// CHROME names another one. sharp, which comes with Astro, makes the files small.
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import sharp from 'sharp';
import { start } from '../src/lib/engine.ts';

const site = fileURLToPath(new URL('..', import.meta.url));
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
  return `
    <h1>A database engine written in Rattle,<br>with its design checked by machine</h1>
    <div class="bytes">${cells.join('')}</div>
    <footer><span>A log stopped at byte ${at}. The commits that are whole come back.</span><span>lemmadb.com</span></footer>`;
}

/** Every claim as a box, by what stands behind it. The empty row belongs to it. */
async function proofs() {
  process.chdir(site);
  const { claims, labels } = await import('../src/lib/results.ts');
  const rows = Object.entries(labels).map(([label, [name, box]]) =>
    `<dt>${name}</dt><dd>${`<i class="${box}"></i>`.repeat(claims.filter((it) => it.label === label).length)}</dd>`);
  return `
    <h1>What is proved,<br>and what is only tested</h1>
    <dl>${rows.join('')}</dl>
    <footer><span>One box for each claim that LemmaDB makes about itself.</span><span>lemmadb.com</span></footer>`;
}

const cards = { home, proofs };

const page = (body) => `<!doctype html>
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
  h1 { font-size: 65px; line-height: 1.12; }
  /* 344 bytes are 8 rows of 43. */
  .bytes { display: grid; grid-template-columns: repeat(43, 25px); font: 15px/29px var(--mono); }
  .bytes i { font-style: normal; text-align: center; }
  .kept { background: var(--proof-wash); color: var(--proof); }
  .kept.c1 { background: color-mix(in oklab, var(--proof-wash), var(--proof) 14%); }
  .torn { background: var(--lost-wash); color: var(--lost); }
  .never { color: var(--soft); opacity: 0.42; }
  dl { display: grid; grid-template-columns: 230px 1fr; font-size: 25px; line-height: 1.5; }
  dd { margin: 0; display: flex; flex-wrap: wrap; align-items: center; gap: 2px 7px; font-size: 21px; }
</style>
<header><span>LemmaDB <span class="box"></span></span><small>Research preview</small></header>
${body}`;

const folder = mkdtempSync(join(tmpdir(), 'lemmadb-cards-'));
mkdirSync(join(site, 'public/cards'), { recursive: true });

async function print(name) {
  const html = join(folder, `${name}.html`);
  const shot = join(folder, `${name}.png`);
  writeFileSync(html, page(await cards[name]()));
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
  console.log(file, size);
}

/** Our mark, an empty tombstone, as a square picture. `edge` is the empty space around it, in parts of 32. */
const mark = (size, edge, background) => sharp(Buffer.from(
  `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 32 32">
    <rect width="32" height="32" fill="${background}"/>
    <rect x="${edge + 2}" y="${edge + 2}" width="${28 - 2 * edge}" height="${28 - 2 * edge}" fill="none" stroke="#0a6b4b" stroke-width="4"/>
  </svg>`)).png({ palette: true });

async function icons() {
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

try {
  const names = process.argv.slice(2);
  for (const name of names.length ? names : Object.keys(cards)) await print(name);
  if (!names.length) await icons();
} finally {
  rmSync(folder, { recursive: true, force: true });
}
