import { useCallback, useEffect, useRef, useState } from "react";
import { ask, stop, type Story } from "./engine";
import { Tape } from "./Tape";

type Found = { style: string; runs: number; wrong: number; first: number | null };
type BugRow = {
  id: string;
  group: "query" | "protocol" | "disk";
  text: string;
  found: Found[];
  example: { style: string; seed: number; tries: number; faults: [number, number]; edits: [number, number]; wrong: string };
};
type Spread = { median: number; low: number; high: number };
type Size = { orders: number; rewind: Spread; duckdb: Spread; duckdbQuery: Spread; loadSeconds: number; restartSeconds: number };
type Study = {
  clean: { style: string; runs: number; wrong: number; crashes: number; midWrite: number; powerCuts: number; checkpoints: number; lost: number }[];
  bugs: BugRow[];
  real: { kills: number; answers: number };
  speed: { duckdb: string; workers: number; batch: number; batches: number; sizes: Size[] };
};

const STYLES = [
  { id: "calm", name: "Nothing", long: "no trouble at all" },
  { id: "restarts", name: "Restarts", long: "processes end while they are idle" },
  { id: "kills", name: "Kills", long: "processes end at any moment, also while saving" },
  { id: "network", name: "Network", long: "and messages get lost, links are cut, machines freeze" },
  { id: "power", name: "Power cuts", long: "and machines lose power, so unsaved writes are gone" },
  { id: "disk", name: "Bad disk", long: "and a disk fails once to save" },
];
const GROUPS = { query: "Computing the answer", protocol: "Working together", disk: "Saving to disk" };
const FIRST = "retries-sync";
const n = (v: number) => v.toLocaleString("en-US");
const styleAt = (id: string) => STYLES.findIndex((s) => s.id === id);

export function App() {
  const [study, setStudy] = useState<Study | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    fetch("./study.json").then((r) => r.json()).then(setStudy, () => setFailed(true));
  }, []);
  if (failed) return <main className="note">The results could not be loaded.</main>;
  if (!study) return <main className="note">Loading</main>;
  return <Page study={study} />;
}

type Wish = { bug: string; style: string; seed: number; hunt: boolean };

function Page({ study }: { study: Study }) {
  const example = (id: string): Wish => {
    const e = study.bugs.find((b) => b.id === id)!.example;
    return { bug: id, style: e.style, seed: e.seed, hunt: false };
  };
  const [wish, setWish] = useState<Wish>(() => example(FIRST));
  const stage = useRef<HTMLElement>(null);
  const total = (k: "crashes" | "runs" | "wrong") => study.clean.reduce((a, c) => a + c[k], 0);
  const never = study.bugs.filter((b) => !["calm", "restarts", "kills"].some((s) => b.found[styleAt(s)]!.wrong));
  const disk = study.bugs.filter((b) => b.group === "disk");
  return (
    <>
      <header>
        <p className="name">Rewind</p>
        <h1>
          {n(total("crashes"))} crashes, {total("wrong") === 0 ? "no" : n(total("wrong"))} wrong answers
        </h1>
        <p className="lead">
          Rewind keeps the answer to a SQL query up to date while rows come in. Several workers share the work, and each of
          them can die at any moment. To see whether it survives that, I put the whole cluster into a simulator where one
          number decides every crash, every delay and every lost message. The same number always gives the same run, so
          any failure can be played again.
        </p>
      </header>

      <main>
        <section ref={stage} className="stage" aria-labelledby="break">
          <h2 id="break">Break it yourself</h2>
          <p>
            Pick a mistake and I put it into the engine. Your browser then runs the real engine in the simulator until a
            reader gets a wrong answer, and cuts that run down to what is needed to cause it.
          </p>
          <Player study={study} wish={wish} setWish={setWish} />
        </section>

        <section aria-labelledby="find">
          <h2 id="find">Killing processes misses {never.length} of the {study.bugs.length} mistakes</h2>
          <p>
            A common way to test recovery is to end processes at random. I planted {study.bugs.length} mistakes, one at a time,
            and ran each through six kinds of trouble. Each kind includes the ones to its left. {never.length} mistakes
            never showed up when processes were only killed, in {n(never[0]!.found[styleAt("kills")]!.runs)} runs each.{" "}
            {never.filter((b) => b.group === "disk").length} of them are about saving to disk, where I planted{" "}
            {disk.length}. The reason is simple: when a process dies, the operating system still holds what it wrote. Only
            a power cut or a failing disk loses it.
          </p>
          <Matrix
            study={study}
            onPick={(id) => {
              setWish(example(id));
              stage.current!.scrollIntoView({ block: "start" });
            }}
          />
          <p className="small">
            Share of runs with a wrong answer, a stuck result or an unreadable checkpoint. {n(10_000)} runs for each
            field, {n(100_000)} where the first {n(10_000)} showed nothing. I chose the mistakes myself, so the count says
            how far a kind of test reaches and not how common such bugs are.
          </p>
        </section>

        <section aria-labelledby="how">
          <h2 id="how">How it survives</h2>
          <ol className="how">
            <li>
              <h3>Draw a line through the stream</h3>
              <p>
                The coordinator asks for a checkpoint. Each worker puts a marker into its stream of rows. Everything before
                the marker belongs to the checkpoint, everything after it does not.
              </p>
            </li>
            <li>
              <h3>Save, then say so</h3>
              <p>
                When the marker has come in from everyone, a worker writes its state to a file, forces it to disk and only
                then reports that it is done.
              </p>
            </li>
            <li>
              <h3>Decide in one place</h3>
              <p>
                When all workers are done, the coordinator writes one line to its log. From then on the checkpoint counts,
                and readers may see it.
              </p>
            </li>
            <li>
              <h3>Go back together</h3>
              <p>
                If anyone dies or misses a message, all workers load the last checkpoint that counts and read the input
                again from there. Messages from before are refused.
              </p>
            </li>
          </ol>
          <p>
            The judge knows none of this. For every answer a reader gets, it takes the input which that answer claims to
            cover and computes the query from scratch with a separate, much simpler program. DuckDB agreed with that
            program on 8,000 random queries.
          </p>
        </section>

        <section aria-labelledby="own">
          <h2 id="own">What it found in my own engine</h2>
          <p>
            Before I planted anything, the simulator failed on my first version. These three had nothing to do with wrong
            numbers: the result just stopped moving.
          </p>
          <dl className="own">
            <div>
              <dt>Readers could wait for ever</dt>
              <dd>
                If checkpoints came faster than a reader's question could travel, the version it asked for was always gone.
                Workers now keep older results for a while.
              </dd>
            </div>
            <div>
              <dt>A slow network caused endless restarts</dt>
              <dd>
                A late checkpoint made everyone go back. That work made the next one late too. The coordinator now waits
                twice as long after each restart that led to nothing.
              </dd>
            </div>
            <div>
              <dt>One lost message cost a whole round</dt>
              <dd>
                If the order to go back was lost, everyone started over, with twice the wait. The coordinator now simply asks
                again, because loading the same checkpoint twice does no harm.
              </dd>
            </div>
          </dl>
          <p>
            Then I left the simulator and ran the same code on real threads and files. I ended the process {n(study.real.kills)} times and
            checked {n(study.real.answers)} answers across the restarts. All were right.
          </p>
        </section>

        <Speed speed={study.speed} />

        <section aria-labelledby="limits">
          <h2 id="limits">What it cannot do</h2>
          <ul className="limits">
            <li>The workers are threads in one process. The simulator has a network that fails, the real one does not exist yet.</li>
            <li>State lives on each machine's own disk. If a disk is lost, so is the state.</li>
            <li>The number of workers is fixed, and there is one coordinator. While it is down, nothing moves.</li>
            <li>It has joins, groups, DISTINCT and nested queries. It has no time windows, no AVG and no division with fractions.</li>
            <li>The simulator only knows the failures that I built in. Data that rots on disk is not one of them.</li>
            <li>Power cuts happened only in the simulator. I did not pull a real plug.</li>
          </ul>
          <p>
            None of the parts are new. <a href="https://arxiv.org/abs/2203.16684">DBSP</a> gives the theory for keeping
            answers up to date.{" "}
            <a href="https://risingwave.com/blog/applying-deterministic-simulation-the-risingwave-story-part-2-of-2/">RisingWave</a>{" "}
            and <a href="https://s2.dev/blog/dst">S2</a> wrote about testing databases in a simulator, and engines like{" "}
            <a href="https://github.com/ArroyoSystems/arroyo">Arroyo</a> do far more than this one. The closest work I found
            is <a href="https://github.com/mananbatraa/deterministic-sim-tester">deterministic-sim-tester</a>, which plants
            five mistakes and reports how often each is found. What I add is the comparison between kinds of trouble.
          </p>
        </section>
      </main>
    </>
  );
}

function Player({ study, wish, setWish }: { study: Study; wish: Wish; setWish: (w: Wish) => void }) {
  const [story, setStory] = useState<{ s: Story; bug: string; style: string } | null>(null);
  const [state, setState] = useState<{ busy: boolean; line: string }>({ busy: true, line: "Loading the engine" });
  const bugAt = study.bugs.findIndex((b) => b.id === wish.bug);
  const text = (id: string) => study.bugs.find((b) => b.id === id)?.text;

  const run = useCallback(() => {
    const [bug, style] = [bugAt, styleAt(wish.style)];
    let line = "";
    setState({ busy: true, line: wish.hunt ? "Running" : "Playing this run" });
    ask(wish.hunt ? { kind: "hunt", bug, style, seed: wish.seed, limit: 20_000 } : { kind: "tell", bug, style, seed: wish.seed, small: true }, (r) => {
      if (r.kind === "progress") {
        line = `${count(r.runs, "run")} with ${r.crashes === 1 ? "1 crash" : `${n(r.crashes)} crashes`} in ${r.seconds.toFixed(1)} s`;
        setState({ busy: true, line });
      } else if (r.kind === "story") {
        const s = r.story;
        setStory({ s, bug: wish.bug, style: wish.style });
        const end = s.wrong ? "the last one failed" : "none failed";
        const cut = s.before && s.tries ? ` Cut down from ${count(s.before[0], "fault")} and ${count(s.before[1], "change")} to ${s.faults.length} and ${s.edits.length}.` : "";
        setState({ busy: false, line: `${line ? `${line}, ${end}.` : `Run ${n(s.seed)}.`}${cut}` });
      } else {
        setState({ busy: false, line: r.kind === "stopped" ? `${line || "Stopped"}, none failed so far.` : `The engine stopped: ${r.text}` });
      }
    });
  }, [bugAt, wish]);
  useEffect(run, [run]);

  const hunt = () => setWish({ ...wish, seed: Math.floor(Math.random() * 1e9), hunt: true });
  return (
    <div className="player">
      <div className="ask">
        <label>
          <span>The mistake</span>
          <select value={wish.bug} onChange={(e) => setWish(e.target.value ? pick(study, e.target.value) : { bug: "", style: wish.style, seed: 1, hunt: false })}>
            <option value="">None, the engine as it is</option>
            {(["query", "protocol", "disk"] as const).map((g) => (
              <optgroup key={g} label={GROUPS[g]}>
                {study.bugs.filter((b) => b.group === g).map((b) => (
                  <option key={b.id} value={b.id}>
                    {b.text}
                  </option>
                ))}
              </optgroup>
            ))}
          </select>
        </label>
        <fieldset>
          <legend>The trouble</legend>
          {STYLES.map((s) => (
            <label key={s.id}>
              <input type="radio" name="style" checked={wish.style === s.id} onChange={() => setWish({ ...wish, style: s.id, hunt: false })} />
              <span>{s.name}</span>
            </label>
          ))}
        </fieldset>
        <button className="go" onClick={state.busy && wish.hunt ? stop : hunt}>
          {state.busy && wish.hunt ? "Stop" : wish.bug ? "Find a run that fails" : "Try to break it"}
        </button>
      </div>
      <p className="state" role="status">
        {state.line}
      </p>
      {story ? (
        <>
          <dl className="facts">
            <div>
              <dt>Mistake</dt>
              <dd>{text(story.bug) ?? "None"}</dd>
            </div>
            <div>
              <dt>Question</dt>
              <dd>
                <code>{story.s.sql}</code>
              </dd>
            </div>
            <div>
              <dt>Faults</dt>
              <dd>
                {story.s.faults.length
                  ? story.s.faults.map((f) => `At ${(f.at / 1000).toFixed(0)} ms, ${f.text}.`).join(" ")
                  : "None. The delays of a normal network are enough."}
              </dd>
            </div>
          </dl>
          <Tape key={`${story.bug}-${story.style}-${story.s.seed}`} story={story.s} />
        </>
      ) : (
        <div className="empty" />
      )}
    </div>
  );
}

const count = (v: number, what: string) => `${n(v)} ${what}${v === 1 ? "" : "s"}`;
function pick(study: Study, id: string): Wish {
  const e = study.bugs.find((b) => b.id === id)!.example;
  return { bug: id, style: e.style, seed: e.seed, hunt: false };
}

function share(f: Found) {
  const p = (100 * f.wrong) / f.runs;
  return f.wrong === 0 ? "never" : p < 0.1 ? "<0.1%" : p < 10 ? `${p.toFixed(1)}%` : `${p.toFixed(0)}%`;
}

function Matrix({ study, onPick }: { study: Study; onPick: (id: string) => void }) {
  return (
    <div className="scroll">
      <table className="matrix">
        <thead>
          <tr>
            <th scope="col">Mistake</th>
            {STYLES.map((s) => (
              <th key={s.id} scope="col" title={s.long}>
                {s.name}
              </th>
            ))}
          </tr>
        </thead>
        {(["query", "protocol", "disk"] as const).map((g) => (
          <tbody key={g}>
            <tr className="group">
              <th colSpan={7} scope="colgroup">
                {GROUPS[g]}
              </th>
            </tr>
            {study.bugs.filter((b) => b.group === g).map((b) => (
              <tr key={b.id}>
                <th scope="row">
                  <button onClick={() => onPick(b.id)}>{b.text}</button>
                </th>
                {b.found.map((f) => (
                  <td
                    key={f.style}
                    title={`${n(f.wrong)} of ${n(f.runs)} runs`}
                    className={f.wrong ? "" : "never"}
                    // The root spreads the small shares out, which matter most here.
                    style={f.wrong ? { "--v": `${Math.round(8 + 70 * Math.sqrt(f.wrong / f.runs))}%` } as React.CSSProperties : undefined}
                  >
                    {share(f)}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        ))}
      </table>
    </div>
  );
}

function Speed({ speed }: { speed: Study["speed"] }) {
  const [at, setAt] = useState<number | null>(null);
  const [W, H, L, B, T, R] = [720, 300, 44, 34, 14, 86];
  const s = speed.sizes;
  const [lo, hi] = [Math.log(s[0]!.orders), Math.log(s.at(-1)!.orders)];
  const top = Math.ceil(Math.max(...s.flatMap((p) => [p.duckdb.high, p.rewind.high])) / 20) * 20;
  const x = (o: number) => L + ((Math.log(o) - lo) / (hi - lo)) * (W - L - R);
  const y = (v: number) => H - B - (v / top) * (H - B - T);
  const line = (k: "rewind" | "duckdb") => s.map((p, i) => `${i ? "L" : "M"}${x(p.orders)} ${y(p[k].median)}`).join("");
  const band = (k: "rewind" | "duckdb") =>
    `M${s.map((p) => `${x(p.orders)} ${y(p[k].high)}`).join("L")}L${[...s].reverse().map((p) => `${x(p.orders)} ${y(p[k].low)}`).join("L")}Z`;
  const wins = s.find((p) => p.rewind.median < p.duckdb.median)!;
  const loses = s.filter((p) => p.rewind.median > p.duckdb.median).at(-1)!;
  const short = (v: number) => (v >= 1e6 ? `${v / 1e6} million` : n(v));
  const last = s.at(-1)!;
  const on = at === null ? null : s[at]!;
  return (
    <section aria-labelledby="speed">
      <h2 id="speed">Is that faster than asking again?</h2>
      <p>
        Below about a million orders, no. I changed {n(speed.batch)} orders at a time and measured how long it took until a
        reader had the new answer, with everything saved to disk. DuckDB saved the change and ran the query again. At{" "}
        {short(loses.orders)} orders DuckDB still won, at {short(wins.orders)} Rewind did. Rewind takes about{" "}
        {Math.round(last.rewind.median)} ms at every size, because most of that is waiting for the disk.
      </p>
      <figure>
        <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-label="Time until the answer is right again, by number of orders. The table below has the numbers." onPointerLeave={() => setAt(null)}>
          {Array.from({ length: top / 20 + 1 }, (_, i) => i * 20).map((v) => (
            <g key={v}>
              <line x1={L} x2={W - R} y1={y(v)} y2={y(v)} className="grid" />
              <text x={L - 8} y={y(v) + 4} textAnchor="end" className="tick">
                {v}
              </text>
            </g>
          ))}
          {s.map((p) => (
            <text key={p.orders} x={x(p.orders)} y={H - 12} textAnchor="middle" className="tick">
              {p.orders >= 1e6 ? `${p.orders / 1e6}M` : `${p.orders / 1e3}k`}
            </text>
          ))}
          {(["duckdb", "rewind"] as const).map((k) => (
            <g key={k} className={k}>
              <path d={band(k)} className="band" />
              <path d={line(k)} className="line" />
              {s.map((p, i) => (
                <circle key={i} cx={x(p.orders)} cy={y(p[k].median)} r={at === i ? 5.5 : 4} />
              ))}
              <text x={x(last.orders) + 12} y={y(last[k].median) + 4} className="end">
                {k === "rewind" ? "Rewind" : "DuckDB"}
              </text>
            </g>
          ))}
          {on && <line x1={x(on.orders)} x2={x(on.orders)} y1={T} y2={H - B} className="cross" />}
          {s.map((p, i) => {
            const left = i ? (x(s[i - 1]!.orders) + x(p.orders)) / 2 : 0;
            const right = i < s.length - 1 ? (x(p.orders) + x(s[i + 1]!.orders)) / 2 : W;
            return <rect key={i} x={left} width={right - left} y={0} height={H} fill="transparent" onPointerEnter={() => setAt(i)} />;
          })}
        </svg>
        <figcaption>
          {on
            ? `${short(on.orders)} orders: Rewind ${on.rewind.median} ms, DuckDB ${on.duckdb.median} ms.`
            : `Milliseconds until the answer is right again. The band holds 8 of 10 of ${speed.batches} batches.`}
        </figcaption>
      </figure>
      <div className="scroll">
        <table className="numbers">
          <thead>
            <tr>
              <th scope="col">Orders</th>
              <th scope="col">Rewind</th>
              <th scope="col">DuckDB, save and ask</th>
              <th scope="col">DuckDB, only ask</th>
              <th scope="col">Rewind, first load</th>
              <th scope="col">Rewind, restart</th>
            </tr>
          </thead>
          <tbody>
            {s.map((p) => (
              <tr key={p.orders}>
                <th scope="row">{n(p.orders)}</th>
                <td>{p.rewind.median.toFixed(1)} ms</td>
                <td>{p.duckdb.median.toFixed(1)} ms</td>
                <td>{p.duckdbQuery.median.toFixed(1)} ms</td>
                <td>{p.loadSeconds.toFixed(2)} s</td>
                <td>{p.restartSeconds.toFixed(2)} s</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="small">
        One laptop with an SSD, {speed.workers} workers, DuckDB {speed.duckdb} with all cores. The query joins orders to
        customers and counts per city. Both ended with the same answer at every size. Rewind keeps all rows in memory. The
        test needed up to 3 GB for 6 million orders.
      </p>
    </section>
  );
}
