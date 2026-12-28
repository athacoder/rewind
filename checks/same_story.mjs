// Does a seed tell the same story in WebAssembly as natively?
//   node checks/same_story.mjs web/public/rewind.wasm
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

const { instance } = await WebAssembly.instantiate(readFileSync(process.argv[2]));
const e = instance.exports;
const read = (at) => JSON.parse(new TextDecoder().decode(new Uint8Array(e.memory.buffer, at, e.length())));
const exe = process.argv[3] ?? new URL("../target/release/rewind", import.meta.url).pathname.slice(1);
let n = 0;
for (const bug of [-1, 0, 5, 9, 14, 18]) {
  for (let style = 0; style < 6; style++) {
    const count = bug < 0 ? 500 : 100;
    const here = read(e.digest(bug, style, 0, count));
    const there = JSON.parse(execFileSync(exe, ["digest", bug, style, 0, count].map(String), { encoding: "utf8" }));
    const other = here.findIndex((h, i) => h !== there[i]);
    if (other >= 0) throw new Error(`bug ${bug}, style ${style}, seed ${other} differs`);
    n += count;
  }
}
console.log(`${n} seeds tell the same story`);
