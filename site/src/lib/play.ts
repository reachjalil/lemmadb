/** The whole database, compiled to WebAssembly from crates/lemmadb-play. It runs here while the site is built, and in the reader's browser. */
export type Status = 'idle' | 'open' | 'failed';
export interface Problem {
  severity: string;
  code: string;
  message: string;
  detail: string | null;
  hint: string | null;
  /** Where in the SQL, counted in bytes */
  at: number | null;
}
export interface Answer {
  tag: string;
  /** Name and type of each column, or null if the statement gives no rows */
  columns: [string, string][] | null;
  rows: (string | null)[][];
  notices: Problem[];
}
export interface Said { status: Status; answers: Answer[]; error: Problem | null }

export interface Play {
  /** Runs SQL in session 0 or 1. */
  run(session: number, sql: string): Said;
  /** Kills the program after this many bytes of its log are written, and starts it again. */
  kill(bytes: number): { good: number; cut: number };
  /** Where each commit ends in the log */
  commits(): number[];
}

export async function start(wasm: BufferSource | Response): Promise<Play> {
  const { instance } = wasm instanceof Response
    ? await WebAssembly.instantiateStreaming(wasm, {})
    : await WebAssembly.instantiate(wasm, {});
  const it = instance.exports as {
    memory: WebAssembly.Memory;
    input(bytes: number): number;
    text(): number;
    length(): number;
    run(session: number, now: number): void;
    crash(bytes: number): void;
    commits(): void;
  };
  const answer = () => JSON.parse(new TextDecoder().decode(new Uint8Array(it.memory.buffer, it.text(), it.length())));
  return {
    run(session, sql) {
      const bytes = new TextEncoder().encode(sql);
      const at = it.input(bytes.length);
      new Uint8Array(it.memory.buffer, at, bytes.length).set(bytes);
      it.run(session, Date.now());
      return answer();
    },
    kill: (bytes) => (it.crash(bytes), answer()),
    commits: () => (it.commits(), answer()),
  };
}

/** The line that an error points at, and a mark under the place, as psql shows them */
export function pointer(sql: string, at: number): { line: string; mark: string } {
  const before = new TextDecoder().decode(new TextEncoder().encode(sql).slice(0, at));
  const start = before.lastIndexOf('\n') + 1;
  const label = `LINE ${before.split('\n').length}: `;
  return { line: label + sql.slice(start).split('\n')[0], mark: ' '.repeat(label.length + before.length - start) + '^' };
}

const numbers = /^(smallint|integer|bigint|real|double precision)$/;
export const isNumber = (type: string) => numbers.test(type);
