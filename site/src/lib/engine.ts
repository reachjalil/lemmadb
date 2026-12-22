/** The engine, compiled to WebAssembly from crates/lemmadb-web. It runs here while the site is built, and in the reader's browser. */
export interface Commit { says: string; end: number }
export interface History { commits: Commit[]; bytes: number[] }
export interface Recovered { good: number; rows: { name: string; balance: number }[] }

export interface Engine {
  accounts(): History;
  recover(bytes: number): Recovered;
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
  };
  const answer = () => JSON.parse(new TextDecoder().decode(new Uint8Array(it.memory.buffer, it.text(), it.length())));
  return {
    accounts: () => (it.accounts(), answer()),
    recover: (bytes) => (it.recover(bytes), answer()),
  };
}
