// Runs the simulator away from the page, so that the page stays smooth.
import type { Ask, Reply } from "./engine";

type Exports = {
  memory: WebAssembly.Memory;
  length(): number;
  tell(bug: number, style: number, seed: number, small: number): number;
  hunt(bug: number, style: number, from: number, count: number): number;
};

let engine: Promise<Exports> | undefined;
let latest = 0;

function load(url: string): Promise<Exports> {
  engine ??= WebAssembly.instantiateStreaming(fetch(url)).then((r) => r.instance.exports as Exports);
  return engine;
}

const read = (e: Exports, at: number) =>
  JSON.parse(new TextDecoder().decode(new Uint8Array(e.memory.buffer, at, e.length())));

const send = (r: Reply) => postMessage(r);

onmessage = async ({ data }: MessageEvent<Ask>) => {
  const { id, bug, style, url } = data;
  latest = id;
  if (data.kind === "stop") return;
  try {
    const e = await load(url);
    if (data.kind === "tell") {
      send({ id, kind: "story", story: read(e, e.tell(bug, style, data.seed, +data.small)) });
      return;
    }
    const start = performance.now();
    let [runs, crashes] = [0, 0];
    let seed: number | null = null;
    while (runs < data.limit && seed === null && latest === id) {
      const [r, c, found] = read(e, e.hunt(bug, style, data.seed + runs, Math.min(100, data.limit - runs)));
      runs += r;
      crashes += c;
      seed = found;
      send({ id, kind: "progress", runs, crashes, seconds: (performance.now() - start) / 1000 });
      // Lets a "stop" come in.
      await new Promise((r) => setTimeout(r));
    }
    if (latest === id || seed !== null) {
      const shown = seed ?? data.seed + runs - 1;
      send({ id, kind: "story", story: read(e, e.tell(bug, style, shown, +(seed !== null))) });
    } else {
      send({ id, kind: "stopped" });
    }
  } catch (error) {
    // After a trap the instance cannot be trusted.
    engine = undefined;
    send({ id, kind: "error", text: String(error) });
  }
};
