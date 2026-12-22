/** The engine, compiled to WebAssembly from crates/lemmadb-web. It runs here while the site is built, and in the reader's browser. */
export interface Commit { says: string; end: number }
export interface History { commits: Commit[]; bytes: number[] }
export interface Recovered { good: number; rows: { name: string; balance: number }[] }
/** A name as its bytes, a number, and the bytes of their key, of which `name` belong to the name. */
export interface Keyed { row: [name: number[] | null, number: number | null]; key: number[]; name: number }

export interface Engine {
  accounts(): History;
  recover(bytes: number): Recovered;
  keys(): Keyed[];
  // Calls on one table of numbers. A transaction and a row are the numbers that `begin` and `insert` gave.
  fresh(): void;
  begin(repeatable: boolean): number;
  insert(xid: number, number: number): number;
  /** Whether it was done at once. If not, the transaction has to wait or was rolled back. */
  update(xid: number, row: number, number: number): boolean;
  /** The row as this transaction sees it */
  read(xid: number, row: number): number | undefined;
  commit(xid: number): boolean;
  abort(xid: number): boolean;
  /** Removes the versions that nobody can see any more, and gives their number. */
  vacuum(): number;
  /** How many versions of rows are stored */
  stored(): number;
}

export async function start(wasm: BufferSource | Response): Promise<Engine> {
  const { instance } = wasm instanceof Response
    ? await WebAssembly.instantiateStreaming(wasm, {})
    : await WebAssembly.instantiate(wasm, {});
  const it = instance.exports as {
    memory: WebAssembly.Memory;
    text(): number;
    length(): number;
    accounts(): void;
    recover(bytes: number): void;
    keys(): void;
    fresh(): void;
    begin(repeatable: boolean): number;
    insert(xid: number, number: number): number;
    update(xid: number, row: number, number: number): number;
    read_row(xid: number, row: number): number;
    commit(xid: number): number;
    roll_back(xid: number): number;
    vacuum(): number;
    stored(): number;
  };
  const answer = () => JSON.parse(new TextDecoder().decode(new Uint8Array(it.memory.buffer, it.text(), it.length())));
  return {
    accounts: () => (it.accounts(), answer()),
    recover: (bytes) => (it.recover(bytes), answer()),
    keys: () => (it.keys(), answer()),
    fresh: () => it.fresh(),
    begin: (repeatable) => it.begin(repeatable),
    insert: (xid, number) => it.insert(xid, number),
    update: (xid, row, number) => it.update(xid, row, number) === 1,
    read: (xid, row) => {
      const number = it.read_row(xid, row);
      return Number.isNaN(number) ? undefined : number;
    },
    commit: (xid) => it.commit(xid) === 1,
    abort: (xid) => it.roll_back(xid) === 1,
    vacuum: () => it.vacuum(),
    stored: () => it.stored(),
  };
}
