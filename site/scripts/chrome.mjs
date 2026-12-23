// Lets a Chrome without a window write one file, a picture or a PDF. The environment variable CHROME names another one.
import { spawn } from 'node:child_process';

const chrome = process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

/** Gives what Chrome said. Whether the file is there is for the caller to see. */
export const write = (...options) =>
  new Promise((done) => {
    let said = '';
    const run = spawn(chrome, [
      '--headless=new', '--no-first-run', '--disable-default-apps', '--disable-extensions', '--disable-background-networking', ...options,
    ], { detached: true });
    // Chrome consists of several processes, and those that it leaves behind would run on.
    const stop = () => {
      try {
        process.kill(-run.pid, 'SIGKILL');
      } catch {
        // It has ended by itself.
      }
    };
    const limit = setTimeout(stop, 120_000);
    run.stderr.on('data', (text) => {
      said += text;
      // Once the file is written, Chrome can take minutes to end by itself.
      if (said.includes('written to file')) stop();
    });
    run.on('error', (error) => {
      clearTimeout(limit);
      done(String(error));
    });
    run.on('exit', () => {
      clearTimeout(limit);
      stop();
      done(said);
    });
  });
