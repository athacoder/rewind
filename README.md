# Rewind

A streaming SQL engine that splits its work over several workers, and a simulator that crashes it. One number
decides every crash, delay and lost message, so any failure can be played again.

**1,104,778 crashes in 450,000 simulated runs, and no reader ever got a wrong answer.**

The question I wanted to answer: a common way to test recovery is to kill processes at random. Which
mistakes can that never find?

I planted 22 mistakes in the engine, one at a time, and ran each through six kinds of trouble. Killing
processes never showed 7 of them, in 100,000 runs each. Six of the 7 are about saving to disk, where I had
planted 8. When a process dies, the operating system still holds what it wrote. Only a power cut or a
failing disk loses it.

I chose the mistakes myself. So this says how far a kind of test reaches, not how common such bugs are.

## Try it

I used Rust 1.101. No C compiler is needed.

    cargo build --release
    target/release/rewind sim disk                       # 20,000 runs with every kind of trouble
    target/release/rewind sim power --bug no-file-sync   # the same with a planted mistake
    target/release/rewind show disk 916 --bug retries-sync --small    # one failure, cut down, as a story

The page runs the same simulator in the browser:

    cargo build --profile wasm --target wasm32-unknown-unknown --lib
    cp target/wasm32-unknown-unknown/wasm/rewind.wasm web/public/
    cd web && npm install && npm run dev

## How it works

- **SQL to stages.** A query becomes a chain of stages: read a table, join, group. Between two stages, each
  row goes to the worker that owns its key. Stages take changes (a row and +1 or -1) and give changes.
- **Checkpoints.** The coordinator starts one, and a marker travels through all streams. A stage saves its
  state when the marker has arrived from every worker. Rows that come after it wait until then.
- **What counts.** A worker syncs its file and the folder, then reports. When all have reported, the
  coordinator writes one record to its log and syncs it. Only then may readers see the result.
- **Recovery.** After a crash or a lost message, all workers load the last checkpoint that counts and read
  the input again from there. Each such round has a number, and messages with an older number are refused.
- **One code, two worlds.** The machines see time, network and disk only through one interface. The
  simulator and the real threads and files both implement it.

The simulated disk keeps what a process sees apart from what would survive a power cut. Unsynced sectors
can be lost in any order. After a failed sync, a second sync says yes and saves nothing, as on Linux.

## How I know that it is right

For every answer, a judge takes the input which the answer claims to cover, and computes the query from
scratch with a separate and much simpler program. It also checks that answers never go back in time, and
that all input is included in the end.

| Check | Result |
|---|---|
| Random queries against the simple program, no crashes | 6,000 queries, 8 rounds each, all equal |
| The simple program against DuckDB | 8,000 queries, all equal |
| Simulated runs, six kinds of trouble | 450,000 runs, 0 wrong |
| Planted mistakes that some kind of run finds | 22 of 22 |
| The same seed twice, and natively against WebAssembly | same story each time |
| A real process, killed and restarted on real files | 294 kills, 3,749 answers, all right |

    cargo test                                                     # about two minutes
    python -m venv .venv && .venv/Scripts/pip install duckdb
    .venv/Scripts/python checks/duckdb_agrees.py 8000
    node checks/same_story.mjs web/public/rewind.wasm

To make all numbers again: `rewind study clean 75000`, `rewind study bugs 0 3` (and `1 3`, `2 3`) and
`checks/speed.py`, each into its file in `results/`. Then `checks/publish.py`.

## What the simulator found in my own code

My first version failed before I had planted anything. All three left the result standing still.

1. **Readers could wait for ever.** If checkpoints came faster than a reader's question could travel, the
   version it asked for was always gone. Workers now keep older results for a while.
2. **A slow network caused endless restarts.** A late checkpoint made everyone go back, and that work made
   the next one late too. The coordinator now doubles its patience after each restart that led to nothing.
3. **One lost message cost a whole round.** If the order to go back was lost, everyone started over. The
   coordinator now asks again.

It also caught a second effect of a planted mistake that I had not thought of. `syncs-again` was meant to
fail only after a failed sync. In 1 of 100,000 runs with power cuts it failed without one: the coordinator
had died between renaming its log and syncing the folder.

## Is it faster than asking again?

Not for small tables. 1,000 orders change at a time, everything is saved to disk, and the clock stops when
a reader has the new answer. Median of 40 batches, on a laptop with an SSD:

| Orders | Rewind, 4 workers | DuckDB 2.0.1, save and ask again |
|---:|---:|---:|
| 10,000 | 35.1 ms | 12.4 ms |
| 100,000 | 34.0 ms | 15.4 ms |
| 1,000,000 | 35.7 ms | 26.6 ms |
| 3,000,000 | 34.2 ms | 43.7 ms |
| 6,000,000 | 33.8 ms | 79.7 ms |

Rewind's time hardly depends on the size, because most of it is waiting for the disk.

## Limits

- The workers are threads in one process. There is no real network code yet.
- State lives on each machine's own disk. If a disk is lost, so is the state.
- The number of workers is fixed, and there is one coordinator. While it is down, nothing moves.
- No time windows, no `AVG`, no division with fractions. Division by zero and overflow give `NULL`.
- All state is in memory. The speed test needed up to 3 GB for 6 million orders.
- The simulator knows only the failures that I built in. Data that rots on disk is not one of them.
- Power cuts happened only in the simulator. On Windows there is no call to sync a folder, so there the
  engine relies on NTFS for file names.

## Earlier work

- [DBSP](https://arxiv.org/abs/2203.16684): the theory of keeping query answers up to date.
- [RisingWave](https://risingwave.com/blog/applying-deterministic-simulation-the-risingwave-story-part-2-of-2/)
  and [S2](https://s2.dev/blog/dst): testing a real database in a simulator.
- [CheckMate](https://arxiv.org/abs/2403.13629): a comparison of checkpoint protocols for streams.
- [deterministic-sim-tester](https://github.com/mananbatraa/deterministic-sim-tester): the closest to this.
  It plants five mistakes and reports how often each is found.
- [Arroyo](https://github.com/ArroyoSystems/arroyo): a streaming engine in Rust that does far more.

What I add is the comparison: which kind of trouble shows which kind of mistake.
