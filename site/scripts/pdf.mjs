// Prints the paper: public/lemmadb-paper.pdf, on A4, with the print style of src/components/paper/paper.css.
//
// usage: npm run build && node scripts/pdf.mjs        and build again, so that dist/ has the new file
//        node scripts/pdf.mjs --check                 says so if the PDF has an older text than dist/
//
// It serves dist/ on a port of its own and lets a local Chrome print the page. CHROME names another one.
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { copyFile, readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';

const site = fileURLToPath(new URL('..', import.meta.url));
const chrome = process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const file = 'public/lemmadb-paper.pdf';
const most = 1_500_000;

// The numbers in the paper come from the repository, so its text can change without anybody touching it.
// printed.sha256 is about the text that was printed.
const page = readFileSync(join(site, 'dist/paper.html'), 'utf8');
const text = page.slice(page.indexOf('<article'), page.indexOf('</article>'))
  .replace(/<script\b.*?<\/script>|<span class="noprint">.*?<\/span>/gs, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');
const now = `${createHash('sha256').update(text).digest('hex')}\n`;
const printed = join(site, 'scripts/print/printed.sha256');
if (process.argv[2] === '--check') {
  const same = existsSync(printed) && readFileSync(printed, 'utf8') === now;
  if (!same) console.log(`${file} has an older text than the page. To print it again: node scripts/pdf.mjs`);
  process.exit(same ? 0 : 1);
}

// The page links to the commit that it was built from, and a commit that isn't pushed yet may never get to GitHub under that name.
// So the links of the PDF name the last one that is there. If its sources aren't the ones that are printed, they name main.
const git = (...words) => execFileSync('git', words, { cwd: site, encoding: 'utf8' }).trim();
const main = git('merge-base', 'HEAD', 'origin/main');
const at = git('diff', '--name-only', main, '--', ':/engine', ':/proofs/results') ? 'main' : main;

// scripts/print/fonts.py says why the PDF has files of its own for two of the fonts.
const fonts = [['Text', 'text', 400], ['Text', 'text', 500], ['Text', 'text', 600], ['Text', 'italic', 400], ['Math', 'math', 400]]
  .map(([family, name, weight]) => `@font-face { font-family: 'Lemma ${family}'; src: url(/print/${name}-${weight}.woff2); ` +
    `font-weight: ${weight}; font-style: ${name === 'italic' ? 'italic' : 'normal'}; }`).join('\n');
const theirs = /@font-face\s*\{[^}]*Lemma (?:Text|Math)[^}]*\}/g;

async function content(path) {
  if (path.startsWith('/print/')) return readFile(join(site, 'scripts', path));
  const bytes = await readFile(join(site, 'dist', path));
  if (path.endsWith('.css')) return bytes.toString().replace(theirs, '');
  if (!path.endsWith('.html')) return bytes;
  return bytes.toString().replace(theirs, '')
    .replace('</head>', `<style>${fonts}</style></head>`)
    // From a file too, a link to another page of the site has to lead there.
    .replace(/(<a\b[^>]*\bhref=")\/(?!\/)/g, '$1https://lemmadb.com/')
    .replace(/(\/lemmadb\/blob\/)(?:main|[0-9a-f]{40})\//g, `$1${at}/`);
}
const types = { '.html': 'text/html', '.css': 'text/css', '.js': 'text/javascript', '.woff2': 'font/woff2', '.wasm': 'application/wasm', '.svg': 'image/svg+xml' };
const server = createServer(async ({ url }, answer) => {
  const path = normalize(new URL(url, 'http://localhost').pathname);
  const found = extname(path) ? path : `${path}.html`;
  try {
    const body = await content(found);
    answer.setHeader('content-type', types[extname(found)] ?? 'application/octet-stream').end(body);
  } catch {
    answer.writeHead(404).end();
  }
});
await new Promise((ready) => server.listen(0, '127.0.0.1', ready));

const folder = mkdtempSync(join(tmpdir(), 'lemmadb-pdf-'));
const out = join(folder, 'paper.pdf');
try {
  const said = await new Promise((done) => {
    let text = '';
    const run = spawn(chrome, [
      '--headless=new', '--no-first-run', '--disable-default-apps', '--disable-extensions', '--disable-background-networking',
      '--virtual-time-budget=5000', '--no-pdf-header-footer', '--generate-pdf-document-outline', `--user-data-dir=${join(folder, 'profile')}`,
      `--print-to-pdf=${out}`, `http://127.0.0.1:${server.address().port}/paper`,
    ]);
    run.stderr.on('data', (it) => (text += it));
    run.on('error', (error) => done(String(error)));
    run.on('close', () => done(text));
  });
  if (!existsSync(out)) throw new Error(`Chrome printed nothing: ${said}`);
  const { size } = statSync(out);
  if (size > most) throw new Error(`The file has ${size} bytes, and more than ${most} is too much`);
  await copyFile(out, join(site, file));
  writeFileSync(printed, now);
  console.log(file, size);
} finally {
  server.close();
  rmSync(folder, { recursive: true, force: true });
}
