// Film the crash figure of the site in Chrome: the real engine recovers in every frame.
//
//   CHROME=path/to/chrome node site/scripts/film.mjs OUT [URL]     writes OUT.gif and OUT.mp4; needs ffmpeg and Node 22
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [out, url = 'https://lemmadb.com/'] = process.argv.slice(2);
if (!out) throw new Error('usage: film.mjs OUT [URL]');
const chrome = process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const work = mkdtempSync(join(tmpdir(), 'lemma-film-'));
const browser = spawn(chrome, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${work}/profile`, '--no-first-run', '--hide-scrollbars', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
try {
  const address = await new Promise((found, failed) => {
    let said = '';
    browser.stderr.on('data', (text) => { const at = /ws:\/\/\S+/.exec((said += text)); if (at) found(at[0]); });
    browser.on('error', failed);
    setTimeout(() => failed(new Error('Chrome did not start')), 20000).unref();
  });
  const socket = new WebSocket(address);
  await new Promise((open, failed) => { socket.onopen = open; socket.onerror = failed; });
  let last = 0, sessionId;
  const waiting = new Map();
  socket.onmessage = ({ data }) => {
    const { id, result, error } = JSON.parse(data);
    if (!waiting.has(id)) return;
    const [done, failed] = waiting.get(id);
    waiting.delete(id);
    if (error) failed(new Error(error.message)); else done(result);
  };
  const call = (method, params = {}) => new Promise((done, failed) => {
    waiting.set(++last, [done, failed]);
    socket.send(JSON.stringify({ id: last, method, params, sessionId }));
  });
  const run = async (expression) => {
    const { result, exceptionDetails } = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  };

  const { targetId } = await call('Target.createTarget', { url: 'about:blank' });
  sessionId = (await call('Target.attachToTarget', { targetId, flatten: true })).sessionId;
  await call('Emulation.setDeviceMetricsOverride', { width: 860, height: 1200, deviceScaleFactor: 2, mobile: false });
  await call('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: 'light' }] });
  await call('Page.navigate', { url });
  let ready = false;
  for (let i = 0; i < 100 && !ready; i++) {
    await new Promise((next) => setTimeout(next, 100));
    ready = await run(`document.readyState === 'complete' && !!document.querySelector('.cut input')`);
  }
  if (!ready) throw new Error('The figure did not load');
  await run(`document.fonts.ready.then(() => new Promise((next) => setTimeout(next, 500)))`);
  const { total, ends } = await run(`({ total: +document.querySelector('.cut input').max, ends: document.querySelector('.cut').dataset.ends.split(' ').map(Number) })`);
  await run(`document.querySelector('.cut figcaption').style.display = 'none'`);

  // Forward through the log, resting where a commit has just become whole.
  const stops = [];
  for (let at = 0; at < total; at += 4) stops.push(at);
  stops.push(...ends);
  const frames = [...new Set(stops)].sort((a, b) => a - b).flatMap((at) => Array(at === total ? 24 : ends.includes(at) ? 10 : 1).fill(at));
  let picture, shown = -1;
  for (const [i, at] of frames.entries()) {
    if (at !== shown) {
      const clip = await run(`(async () => {
        const slider = document.querySelector('.cut input');
        slider.value = ${at};
        slider.dispatchEvent(new Event('input', { bubbles: true }));
        await new Promise((next) => requestAnimationFrame(() => requestAnimationFrame(next)));
        const box = document.querySelector('.cut').getBoundingClientRect();
        return { x: box.x + scrollX - 24, y: box.y + scrollY - 20, width: box.width + 48, height: box.height + 40, scale: 1 };
      })()`);
      picture = Buffer.from((await call('Page.captureScreenshot', { format: 'png', clip, captureBeyondViewport: true })).data, 'base64');
      shown = at;
    }
    writeFileSync(join(work, `${String(i).padStart(4, '0')}.png`), picture);
  }
  socket.close();
  const film = (...args) => execFileSync('ffmpeg', ['-loglevel', 'error', '-y', '-framerate', '12', '-i', join(work, '%04d.png'), ...args]);
  film('-vf', 'pad=ceil(iw/2)*2:ceil(ih/2)*2', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-crf', '18', '-movflags', '+faststart', `${out}.mp4`);
  film('-vf', 'scale=900:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=64[p];[b][p]paletteuse=dither=none', `${out}.gif`);
  console.log(`${frames.length} frames of ${total} bytes: ${out}.gif, ${out}.mp4`);
} finally {
  const gone = new Promise((done) => browser.once('exit', done));
  if (browser.kill()) await gone;
  rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
