export type Cell = string | number | boolean | null;
export type Table = { total: number; rows: [Cell[], number][] };
export type Answer = {
  at: number;
  n: number;
  run: number;
  upto: number[];
  right: boolean;
  got: Table;
  want: Table | null;
};
export type Story = {
  sql: string;
  columns: string[];
  workers: number;
  seed: number;
  ended: number;
  crashes: number;
  messages: number;
  lost: number;
  wrong: string | null;
  tries?: number;
  before?: [number, number];
  answers: Answer[];
  faults: { at: number; node: number; text: string }[];
  edits: { at: number; table: string; worker: number; changes: [number, Cell[]][] }[];
  events: [at: number, node: number, kind: string, text: string][];
  flights: [from: number, to: number, sent: number, arrives: number | null, msg: string][];
};

type Base = { id: number; url: string; bug: number; style: number };
export type Ask =
  | (Base & { kind: "tell"; seed: number; small: boolean })
  | (Base & { kind: "hunt"; seed: number; limit: number })
  | (Base & { kind: "stop" });

export type Reply = { id: number } & (
  | { kind: "progress"; runs: number; crashes: number; seconds: number }
  | { kind: "story"; story: Story }
  | { kind: "stopped" }
  | { kind: "error"; text: string }
);

const url = new URL("./rewind.wasm", document.baseURI).href;
let worker: Worker | undefined;
let id = 0;

/** Only the answers to the newest question reach `onReply`. */
export function ask(q: Omit<Extract<Ask, { kind: "tell" }>, "id" | "url"> | Omit<Extract<Ask, { kind: "hunt" }>, "id" | "url">, onReply: (r: Reply) => void) {
  worker ??= new Worker(new URL("./engine.worker.ts", import.meta.url), { type: "module" });
  const mine = ++id;
  worker.onmessage = ({ data }: MessageEvent<Reply>) => {
    if (data.id === mine) onReply(data);
  };
  worker.postMessage({ ...q, id: mine, url });
}

/** Ends a hunt. Its own answer still arrives. */
export function stop() {
  worker?.postMessage({ id: -1, kind: "stop", url, bug: -1, style: 0 });
}
