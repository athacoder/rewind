import { useEffect, useMemo, useRef, useState } from "react";
import type { Answer, Cell, Story, Table } from "./engine";

const LANE = 46;
const TOP = 14;
const HIDDEN = /^(Beat|Ask|Latest|Gone)\b/;

export const ms = (micros: number) => (micros / 1000).toFixed(1);
const nodeName = (n: number, workers: number) => (n === 0 ? "coordinator" : n > workers ? "reader" : `worker ${n}`);

/** The engine's own message, in words. */
function inWords(msg: string): { kind: "rows" | "checkpoint" | "restart" | "reader"; text: string } {
  const name = msg.match(/^\w+/)![0];
  const n = msg.match(/\bn: (\d+)/)?.[1];
  const id = msg.match(/\b(?:id|to): (?:Some\()?(\d+\.\d+)/)?.[1];
  switch (name) {
    case "Rows":
      return { kind: "rows", text: "rows" };
    case "Barrier":
      return { kind: "checkpoint", text: `everything before this belongs to checkpoint ${n}` };
    case "Trigger":
      return { kind: "checkpoint", text: `take checkpoint ${n}` };
    case "Done":
      return { kind: "checkpoint", text: `my part of checkpoint ${n} is saved` };
    case "Commit":
      return { kind: "checkpoint", text: `checkpoint ${id} counts` };
    case "Restore":
      return { kind: "restart", text: id ? `go back to checkpoint ${id}` : "start from nothing" };
    case "Ready":
      return { kind: "restart", text: "I am ready" };
    case "Start":
      return { kind: "restart", text: "read on" };
    case "Broken":
      return { kind: "restart", text: "I missed a message" };
    case "Read":
      return { kind: "reader", text: `show checkpoint ${id}` };
    default:
      return { kind: "reader", text: "the rows of the result" };
  }
}

/** When each machine was off. */
function gaps(s: Story): [number, number][][] {
  const off: [number, number][][] = Array.from({ length: s.workers + 2 }, () => []);
  for (const [at, node, kind] of s.events) {
    if (kind === "kill" || kind === "power") off[node]!.push([at, s.ended]);
    if (kind === "start" && off[node]!.length) off[node]!.at(-1)![1] = at;
  }
  return off;
}

const bad = (kind: string) => kind === "kill" || kind === "power" || kind === "sync" || kind === "alarm" || kind === "wrong";
const important = (kind: string, text: string) => kind !== "answer" && !(kind === "note" && text.endsWith("counts"));

export function Tape({ story: s }: { story: Story }) {
  const [t, setT] = useState(s.ended);
  const [playing, setPlaying] = useState(false);
  const [width, setWidth] = useState(800);
  const [tip, setTip] = useState<{ x: number; y: number; text: string } | null>(null);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const watch = new ResizeObserver(([e]) => setWidth(e!.contentRect.width));
    watch.observe(box.current!);
    return () => watch.disconnect();
  }, []);

  useEffect(() => {
    if (!playing) return;
    let frame = 0;
    let last = performance.now();
    const step = (now: number) => {
      // One simulated millisecond takes a tenth of a second.
      const passed = (now - last) * 10;
      last = now;
      setT((t) => Math.min(t + passed, s.ended));
      frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => cancelAnimationFrame(frame);
  }, [playing, s]);
  useEffect(() => {
    if (t >= s.ended) setPlaying(false);
  }, [t, s]);

  const off = useMemo(() => gaps(s), [s]);
  const flights = useMemo(
    () => s.flights.filter((f) => !HIDDEN.test(f[4])).map((f) => ({ f, words: inWords(f[4]) })),
    [s],
  );
  const steps = useMemo(() => [...new Set(s.events.filter((e) => important(e[2], e[3])).map((e) => e[0]))], [s]);

  const label = width < 560 ? 0 : 92;
  const room = width - label - 10;
  const span = Math.min(room * 45, s.ended);
  const from = Math.max(0, Math.min(t - span * 0.72, s.ended - span));
  const x = (at: number) => label + ((at - from) / span) * room;
  const y = (node: number) => TOP + LANE * node + LANE / 2;
  const lanes = s.workers + 2;
  const height = TOP + LANE * lanes + 18;
  const seen = (a: number, b = a) => b >= from && a <= from + span;
  const tick = [1000, 2000, 5000, 10000, 20000].find((g) => (g / span) * room > 52) ?? 50000;
  const ticks = Array.from({ length: Math.ceil(span / tick) + 1 }, (_, i) => (Math.ceil(from / tick) + i) * tick).filter((v) => seen(v));

  const go = (at: number) => {
    setPlaying(false);
    setT(Math.max(0, Math.min(s.ended, at)));
  };
  const before = steps.filter((e) => e < t - 1).at(-1);
  const after = steps.find((e) => e > t + 1);
  const answer = s.answers.filter((a) => a.at <= t).at(-1);
  const past = s.events.filter((e) => e[0] <= t && e[2] !== "answer" && e[2] !== "wrong").slice(-7);
  const hover = (text: string) => ({
    onPointerMove: (e: React.PointerEvent) => {
      const r = box.current!.getBoundingClientRect();
      setTip({ x: Math.min(e.clientX - r.left, r.width - 230), y: e.clientY - r.top, text });
    },
    onPointerLeave: () => setTip(null),
  });

  return (
    <div className="tape">
      <div className="deck">
        <button onClick={() => go(before ?? 0)} disabled={t <= 0}>
          <Icon d="M4 3v10M13 3v10L6 8z" /> Back
        </button>
        <button
          className="main"
          onClick={() => {
            if (t >= s.ended) setT(Math.max(0, s.ended - 60_000));
            setPlaying(!playing);
          }}
        >
          {playing ? <Icon d="M5 3v10M11 3v10" line /> : <Icon d="M4 3v10l9-5z" />}
          {playing ? "Pause" : t >= s.ended ? "Play the end again" : "Play"}
        </button>
        <button onClick={() => go(after ?? s.ended)} disabled={t >= s.ended}>
          Next <Icon d="M12 3v10M3 3v10l7-5z" />
        </button>
        <span className="clock">
          {ms(t)} <small>of {ms(s.ended)} ms</small>
        </span>
      </div>

      <div className="whole">
        <svg viewBox="0 0 1000 24" preserveAspectRatio="none" aria-hidden>
          {s.events.map(([at, , kind, text], i) => {
            const px = (at / s.ended) * 1000;
            if (bad(kind)) return <rect key={i} x={px - 1.5} width={3} y={0} height={24} className="m-bad" />;
            if (kind === "cut" || kind === "stall") return <rect key={i} x={px - 1} width={2} y={4} height={16} className="m-net" />;
            if (text.endsWith("counts")) return <rect key={i} x={px} width={1} y={13} height={11} className="m-ck" />;
            return null;
          })}
          <rect x={(from / s.ended) * 1000} width={(span / s.ended) * 1000} y={0} height={24} className="m-win" />
        </svg>
        <input
          type="range"
          min={0}
          max={s.ended}
          step={100}
          value={t}
          aria-label="Time in the run"
          aria-valuetext={`${ms(t)} milliseconds`}
          onChange={(e) => go(+e.target.value)}
        />
      </div>

      <div className="lanes" ref={box}>
        <svg width={width} height={height} role="img" aria-label={`Messages between ${lanes} machines, up to ${ms(t)} ms`}>
          <defs>
            <clipPath id="room">
              <rect x={label} y={0} width={room + 10} height={height} />
            </clipPath>
          </defs>
          {ticks.map((v) => (
            <g key={v}>
              <line x1={x(v)} x2={x(v)} y1={TOP} y2={height - 18} className="grid" />
              <text x={x(v)} y={height - 3} className="tick" textAnchor="middle">
                {v / 1000}
              </text>
            </g>
          ))}
          <g clipPath="url(#room)">
            {off.map((list, node) => {
              const at = y(node);
              return (
                <g key={node}>
                  <line x1={label} x2={label + room} y1={at} y2={at} className={`lane ${node > s.workers ? "out" : ""}`} />
                  {list.filter(([a, b]) => a <= t && seen(a, b)).map(([a, b]) => (
                    <rect key={a} x={x(a)} y={at - 9} width={x(Math.min(b, t)) - x(a)} height={18} className="off" />
                  ))}
                </g>
              );
            })}
            {flights.map(({ f: [a, b, sent, arrives, msg], words }, i) => {
              const lost = arrives === null;
              const end = arrives ?? sent + 900;
              if (sent > t || a === b || !seen(sent, end)) return null;
              const part = Math.min(1, (t - sent) / (end - sent)) * (lost ? 0.45 : 1);
              const [x1, y1] = [x(sent), y(a)];
              const [x2, y2] = [x1 + (x(end) - x1) * part, y1 + (y(b) - y1) * part];
              const text = `${nodeName(a, s.workers)} to ${nodeName(b, s.workers)}: ${words.text}${lost ? " (lost)" : ""}`;
              return (
                <g key={i} className={`flight ${lost ? "lost" : words.kind}`} {...hover(words.kind === "rows" ? `${text}\n${msg}` : text)}>
                  <line x1={x1} y1={y1} x2={x2} y2={y2} />
                  <line x1={x1} y1={y1} x2={x2} y2={y2} className="hit" />
                  {lost ? (
                    <path d={`M${x2 - 4} ${y2 - 4}l8 8m0 -8l-8 8`} />
                  ) : (
                    <circle cx={x2} cy={y2} r={part < 1 ? 3.5 : 2} />
                  )}
                </g>
              );
            })}
            {s.events.map(([at, node, kind, text], i) => {
              if (at > t || !seen(at)) return null;
              const [px, py] = [x(at), y(node)];
              const tipOf = hover(`${ms(at)} ms, ${nodeName(node, s.workers)}: ${text}`);
              if (kind === "kill" || kind === "power")
                return (
                  <g key={i} className="crash" {...tipOf}>
                    <circle cx={px} cy={py} r={10} />
                    {kind === "kill" ? <path d={`M${px - 4} ${py - 4}l8 8m0 -8l-8 8`} /> : <path d={`M${px + 2} ${py - 6}l-5 7h6l-5 6`} />}
                  </g>
                );
              if (kind === "sync")
                return (
                  <g key={i} className="crash" {...tipOf}>
                    <rect x={px - 9} y={py - 9} width={18} height={18} rx={3} />
                    <path d={`M${px} ${py - 5}v6m0 2.5v1.5`} />
                  </g>
                );
              if (text.endsWith("counts"))
                return (
                  <g key={i} className="counts" {...tipOf}>
                    <rect x={px - 6} y={py - 6} width={12} height={12} rx={2} />
                    <path d={`M${px - 3} ${py}l2 2.5l4 -5`} />
                  </g>
                );
              if (kind === "answer") {
                const wrong = s.answers.find((a) => a.at === at)?.right === false || (at === s.ended && s.wrong !== null);
                return <circle key={i} cx={px} cy={py} r={5} className={wrong ? "answer no" : "answer"} {...tipOf} />;
              }
              return null;
            })}
            <line x1={x(t)} x2={x(t)} y1={4} y2={height - 18} className="now" />
          </g>
          {off.map((_, node) => (
            <text key={node} x={label ? 0 : 2} y={y(node) + (label ? 4 : -13)} className="who">
              {nodeName(node, s.workers)}
            </text>
          ))}
        </svg>
        {tip && (
          <div className="tip" style={{ left: Math.max(0, tip.x + 12), top: tip.y + 14 }}>
            {tip.text}
          </div>
        )}
      </div>

      <ul className="legend">
        <li className="rows">rows</li>
        <li className="checkpoint">checkpoint</li>
        <li className="restart">going back</li>
        <li className="reader">a reader asks</li>
        <li className="lost">lost</li>
        <li className="crash">crash</li>
        <li className="crash square">failed sync</li>
      </ul>

      <div className="under">
        <section>
          <h3>What happened</h3>
          <ol className="log">
            {past.map(([at, node, kind, text], i) => (
              <li key={`${at}-${i}`} className={bad(kind) ? "bad" : ""}>
                <span>{ms(at)}</span>
                <span>
                  <b>{nodeName(node, s.workers)}</b> {text.replace(/^worker \d+ /, "")}
                </span>
              </li>
            ))}
          </ol>
        </section>
        <Seen s={s} a={answer} t={t} />
      </div>
    </div>
  );
}

function Icon({ d, line }: { d: string; line?: boolean }) {
  return (
    <svg className={line ? "icon line" : "icon"} width="16" height="16" viewBox="0 0 16 16" aria-hidden>
      <path d={d} />
    </svg>
  );
}

const show = (c: Cell) => (c === null ? "NULL" : String(c));

/** What a reader has, against what the query gives on the same input. */
function Seen({ s, a, t }: { s: Story; a: Answer | undefined; t: number }) {
  const covered = a ? a.upto.reduce((x, y) => x + y, 0) : 0;
  const arrived = s.edits.filter((e) => e.at <= t).length;
  const ended = t >= s.ended;
  const key = (r: [Cell[], number]) => JSON.stringify(r[0]);
  const count = (list: Table | null | undefined, k: string) => list?.rows.find((r) => key(r) === k)?.[1] ?? 0;
  const rows = a
    ? [...a.got.rows, ...(a.want?.rows ?? []).filter((r) => !count(a.got, key(r)))].map((r) => {
        const got = count(a.got, key(r));
        const want = a.want ? count(a.want, key(r)) : got;
        return { cells: r[0], got, want };
      })
    : [];
  const more = a ? a.got.total - a.got.rows.reduce((n, r) => n + r[1], 0) : 0;
  return (
    <section>
      <h3>What a reader sees</h3>
      <p className="cover">
        {a ? `Checkpoint ${a.n}. It covers ${covered} of the ${arrived} changes that have arrived.` : "Nothing yet."}
      </p>
      {ended && s.wrong && <p className="verdict bad">{s.wrong}</p>}
      {ended && !s.wrong && <p className="verdict good">Every answer in this run was right.</p>}
      {a && (
        <div className="scroll">
          <table>
            <thead>
              <tr>
                {s.columns.map((c) => (
                  <th key={c}>{c}</th>
                ))}
                {a.want && <th>verdict</th>}
              </tr>
            </thead>
            <tbody>
              {rows.map((r, i) => (
                <tr key={i} className={r.got === r.want ? "" : r.got > r.want ? "extra" : "missing"}>
                  {r.cells.map((c, j) => (
                    <td key={j}>{show(c)}</td>
                  ))}
                  {a.want && (
                    <td>
                      {r.got === r.want ? "right" : `shown ${times(r.got)}, should be ${times(r.want)}`}
                    </td>
                  )}
                </tr>
              ))}
              {!rows.length && (
                <tr>
                  <td colSpan={s.columns.length}>no rows</td>
                </tr>
              )}
            </tbody>
          </table>
          {more > 0 && <p className="cover">and {more} more rows</p>}
        </div>
      )}
    </section>
  );
}

const times = (n: number) => (n === 0 ? "never" : n === 1 ? "once" : `${n} times`);
