//! Runs its share of every stage, and saves its state at each checkpoint.

use std::collections::VecDeque;

use super::{COORDINATOR, Id, Io, Lane, Msg, Node, SharedJob, Timer, sync};
use crate::bugs::{self, Bug};
use crate::codec::{Dec, Enc, frame, unframe};
use crate::disk::Res;
use crate::engine::ops::{self, State};
use crate::engine::plan::Core;
use crate::value::{Change, Map, Row, add, hash_of};

pub fn owner(key: &Row, workers: usize) -> usize {
    (hash_of(key) % workers as u64) as usize
}

/// What arrives at one stage from one worker, on one port.
#[derive(Default)]
struct Channel {
    seq: u64,
    /// The barrier has come, so later messages wait here until it has come everywhere.
    held: Option<VecDeque<Msg>>,
}

/// A checkpoint in the making.
struct Taking {
    n: u64,
    whole: bool,
    /// One part for each stage, copied when the barrier passes it.
    parts: Vec<Option<Vec<u8>>>,
    upto: u64,
    shown: Vec<Change>,
}

/// Saved, but not known to count.
struct Prepared {
    id: Id,
    upto: u64,
    changes: Vec<Change>,
}

struct Past {
    /// The version before these changes.
    before: (Id, u64),
    until: u64,
    changes: Vec<Change>,
}

pub struct Worker {
    me: usize,
    job: SharedJob,
    run: u64,
    reading: bool,
    broken: bool,
    upto: u64,
    budget: usize,
    states: Vec<State>,
    channels: Vec<Vec<Channel>>,
    sent: Map<(usize, usize, usize), u64>,
    fresh: Vec<Change>,
    taking: Option<Taking>,
    prepared: Option<Prepared>,
    view: Map<Row, i64>,
    view_at: Option<(Id, u64)>,
    /// Changes that led to the view, newest last: what to take back to show an older one.
    past: VecDeque<Past>,
    /// The files that make up the newest saved state, oldest first.
    chain: Vec<Id>,
}

fn file(id: Id) -> String {
    format!("{:08}-{:06}.ck", id.n, id.run)
}

fn parse(name: &str) -> Option<Id> {
    let (n, run) = name.strip_suffix(".ck")?.split_once('-')?;
    Some(Id { n: n.parse().ok()?, run: run.parse().ok()? })
}

impl Worker {
    /// `me` counts from 1, as node numbers do.
    pub fn new(me: usize, job: SharedJob) -> Self {
        let mut w = Worker {
            me,
            job,
            run: 0,
            reading: false,
            broken: false,
            upto: 0,
            budget: 0,
            states: vec![],
            channels: vec![],
            sent: Map::default(),
            fresh: vec![],
            taking: None,
            prepared: None,
            view: Map::default(),
            view_at: None,
            past: VecDeque::new(),
            chain: vec![],
        };
        w.forget();
        w
    }

    fn forget(&mut self) {
        let first = owner(&[].into(), self.job.workers) + 1 == self.me;
        self.states = self.job.stages.iter().map(|s| State::new(&s.core, first)).collect();
        self.view.clear();
        self.view_at = None;
        self.past.clear();
        self.upto = 0;
        self.chain.clear();
    }

    fn restore(&mut self, io: &mut dyn Io, run: u64, to: Option<Id>) -> Res<()> {
        let alive = self.run > 0;
        self.run = run;
        self.reading = false;
        self.broken = false;
        self.budget = self.job.timing.per_checkpoint;
        self.sent.clear();
        self.fresh.clear();
        self.taking = None;
        self.prepared = None;
        let lanes = |s: &crate::engine::plan::Stage| s.ports() * self.job.workers;
        self.channels =
            self.job.stages.iter().map(|s| (0..lanes(s)).map(|_| Channel::default()).collect()).collect();
        if alive && bugs::has(Bug::KeepsMemory) {
            self.upto = self.view_at.map_or(0, |v| v.1);
        } else {
            self.forget();
            if let Some(id) = to
                && self.load(io, id)?.is_none()
            {
                io.alarm(format!("worker {} cannot read checkpoint {id:?}", self.me));
                return Ok(());
            }
        }
        io.send(COORDINATOR, Msg::Ready { run });
        Ok(())
    }

    /// Reads a checkpoint and those it builds on. `None` means that it is missing or damaged.
    fn load(&mut self, io: &mut dyn Io, id: Id) -> Res<Option<()>> {
        let names = io.disk().list()?;
        let mut files = vec![];
        let mut next = Some(id);
        while let Some(id) = next {
            if !names.contains(&file(id)) {
                return Ok(None);
            }
            let bytes = io.disk().read(&file(id))?;
            let Some((body, _)) = unframe(&bytes) else { return Ok(None) };
            let mut d = Dec(body);
            next = match (d.u64(), d.u64(), d.u64()) {
                (Some(0), ..) => None,
                (Some(_), Some(n), Some(run)) => Some(Id { n, run }),
                _ => return Ok(None),
            };
            files.push((id, body.to_vec()));
        }
        files.reverse();
        Ok(self.replay(&files))
    }

    fn replay(&mut self, files: &[(Id, Vec<u8>)]) -> Option<()> {
        for (id, body) in files {
            let mut d = Dec(body);
            // Which file this one builds on, which `load` has read already.
            let _ = (d.u64()?, d.u64()?, d.u64()?);
            self.upto = d.u64()?;
            for s in &mut self.states {
                s.load(&mut Dec(d.bytes()?))?;
            }
            for (row, w) in ops::get_rows(&mut d)? {
                add(&mut self.view, &row, w);
            }
            self.chain.push(*id);
            self.view_at = Some((*id, self.upto));
        }
        Some(())
    }

    /// Returns whether there was anything to read.
    fn poll(&mut self, io: &mut dyn Io) -> bool {
        let want = self.job.timing.batch.min(self.budget);
        let edits = io.input(self.upto, want);
        self.upto += edits.len() as u64;
        self.budget -= edits.len();
        if edits.is_empty() {
            return false;
        }
        for i in 0..self.job.stages.len() {
            if let Core::Scan { table } = self.job.stages[i].core {
                let mine = edits.iter().filter(|e| e.table == table);
                let batch: Vec<Change> = mine.flat_map(|e| e.changes.iter().cloned()).collect();
                if !batch.is_empty() {
                    self.pass_on(io, i, batch);
                }
            }
        }
        true
    }

    /// Rows that leave a stage: to the next one, wherever their key lives, or into the result.
    fn pass_on(&mut self, io: &mut dyn Io, stage: usize, mut batch: Vec<Change>) {
        let job = self.job.clone();
        ops::steps(&job.stages[stage].steps, &mut batch);
        let Some(to) = &job.stages[stage].to else {
            self.fresh.extend(batch);
            return;
        };
        let mut boxes = vec![vec![]; job.workers];
        for (row, w) in batch {
            boxes[owner(&ops::key(&to.keys, &row), job.workers)].push((row, w));
        }
        let lane = Lane { stage: to.stage, port: to.port };
        for (i, rows) in boxes.into_iter().enumerate() {
            if !rows.is_empty() {
                let seq = self.number(lane, i);
                io.send(i + 1, Msg::Rows { run: self.run, lane, seq, rows });
            }
        }
    }

    fn number(&mut self, lane: Lane, to: usize) -> u64 {
        let n = self.sent.entry((lane.stage, lane.port, to)).or_insert(0);
        *n += 1;
        *n
    }

    fn arrived(&mut self, io: &mut dyn Io, from: usize, msg: Msg) -> Res<()> {
        let (Msg::Rows { lane, seq, .. } | Msg::Barrier { lane, seq, .. }) = &msg else { unreachable!() };
        let (lane, seq) = (*lane, *seq);
        let c = &mut self.channels[lane.stage][lane.port * self.job.workers + from - 1];
        if seq != c.seq + 1 && !bugs::has(Bug::GapIgnored) {
            io.note(format_args!("expected message {} from {from}, got {seq}", c.seq + 1));
            self.broken = true;
            io.send(COORDINATOR, Msg::Broken { run: self.run });
            return Ok(());
        }
        c.seq = seq;
        match &mut c.held {
            Some(queue) => queue.push_back(msg),
            None => self.take(io, from, msg)?,
        }
        Ok(())
    }

    fn take(&mut self, io: &mut dyn Io, from: usize, msg: Msg) -> Res<()> {
        match msg {
            Msg::Rows { lane, rows, .. } => {
                let mut out = vec![];
                self.states[lane.stage].take(lane.port, rows, &mut out);
                if !out.is_empty() {
                    self.pass_on(io, lane.stage, out);
                }
            }
            Msg::Barrier { lane, n, .. } => {
                if bugs::has(Bug::NoAlignment) {
                    let seen =
                        self.taking.as_ref().is_some_and(|t| t.n == n && t.parts[lane.stage].is_some());
                    let past = self.chain.last().is_some_and(|c| c.n >= n);
                    return if seen || past { Ok(()) } else { self.pass(io, lane.stage, n) };
                }
                self.channels[lane.stage][lane.port * self.job.workers + from - 1].held =
                    Some(VecDeque::new());
                if self.channels[lane.stage].iter().any(|c| c.held.is_none()) {
                    return Ok(());
                }
                self.pass(io, lane.stage, n)?;
                let held: Vec<_> =
                    self.channels[lane.stage].iter_mut().map(|c| c.held.take().unwrap()).collect();
                for (i, queue) in held.into_iter().enumerate() {
                    for m in queue {
                        let c = &mut self.channels[lane.stage][i];
                        match &mut c.held {
                            Some(q) => q.push_back(m),
                            None => self.take(io, i % self.job.workers + 1, m)?,
                        }
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    /// The barrier passes a stage: everything before it is in, nothing after it is.
    fn pass(&mut self, io: &mut dyn Io, stage: usize, n: u64) -> Res<()> {
        let mut out = vec![];
        self.states[stage].flush(&mut out);
        if !out.is_empty() {
            self.pass_on(io, stage, out);
        }
        let whole_every = self.job.timing.whole_every;
        let (len, stages) = (self.chain.len(), self.states.len());
        let t = self.taking.get_or_insert_with(|| Taking {
            n,
            whole: len == 0 || len >= whole_every,
            parts: vec![None; stages],
            upto: 0,
            shown: vec![],
        });
        let mut e = Enc::default();
        if !bugs::has(Bug::LateState) {
            self.states[stage].save(t.whole, &mut e);
        }
        t.parts[stage] = Some(e.0);
        if let Core::Scan { .. } = self.job.stages[stage].core {
            t.upto = self.upto;
        }
        match self.job.stages[stage].to.as_ref().map(|to| Lane { stage: to.stage, port: to.port }) {
            Some(lane) => {
                for i in 0..self.job.workers {
                    let seq = self.number(lane, i);
                    io.send(i + 1, Msg::Barrier { run: self.run, lane, seq, n });
                }
            }
            None => t.shown = std::mem::take(&mut self.fresh),
        }
        if self.taking.as_ref().unwrap().parts.iter().all(Option::is_some) {
            self.persist(io)
        } else {
            Ok(())
        }
    }

    fn persist(&mut self, io: &mut dyn Io) -> Res<()> {
        let mut t = self.taking.take().unwrap();
        let id = Id { n: t.n, run: self.run };
        if bugs::has(Bug::LateState) {
            for (part, s) in t.parts.iter_mut().zip(&mut self.states) {
                let mut e = Enc::default();
                s.save(t.whole, &mut e);
                *part = Some(e.0);
            }
        }
        if bugs::has(Bug::LateOffsets) {
            t.upto = self.upto;
        }
        let base = self.chain.last().filter(|_| !t.whole);
        let mut e = Enc::default();
        e.u64(base.is_some() as u64);
        e.u64(base.map_or(0, |b| b.n));
        e.u64(base.map_or(0, |b| b.run));
        e.u64(t.upto);
        t.parts.iter().for_each(|p| e.bytes(p.as_ref().unwrap()));
        let mut changes: Map<Row, i64> = Map::default();
        t.shown.iter().for_each(|(r, w)| {
            add(&mut changes, r, *w);
        });
        if t.whole {
            let mut all = self.view.clone();
            changes.iter().for_each(|(r, w)| {
                add(&mut all, r, *w);
            });
            ops::put_rows(all.len(), all.iter(), &mut e);
            self.chain.clear();
        } else {
            ops::put_rows(changes.len(), changes.iter(), &mut e);
        }
        self.chain.push(id);
        let name = file(id);
        io.disk().append(&name, &frame(&e.0))?;
        if !bugs::has(Bug::NoFileSync) {
            sync(io, &name)?;
        }
        if !bugs::has(Bug::NoFolderSync) {
            io.disk().sync_dir()?;
        }
        if bugs::has(Bug::EarlyDelete) {
            self.clean(io)?;
        }
        self.prepared = Some(Prepared { id, upto: t.upto, changes: changes.into_iter().collect() });
        io.send(COORDINATOR, Msg::Done { run: self.run, n: id.n });
        Ok(())
    }

    /// This checkpoint counts now, so it can be shown, and older files can go.
    fn counts(&mut self, io: &mut dyn Io, id: Id) -> Res<()> {
        let Some(p) = self.prepared.take_if(|p| p.id == id) else { return Ok(()) };
        for (row, w) in &p.changes {
            add(&mut self.view, row, *w);
        }
        let now = io.now();
        while self.past.front().is_some_and(|p| p.until < now) {
            self.past.pop_front();
        }
        if let Some(before) = self.view_at {
            let until = now + self.job.timing.remember;
            self.past.push_back(Past { before, until, changes: p.changes });
        }
        self.view_at = Some((id, p.upto));
        self.clean(io)
    }

    /// The result at a checkpoint that counts, if it is still known.
    fn version(&self, id: Id) -> Option<(u64, Vec<Change>)> {
        let (at, upto) = self.view_at?;
        let list = |v: &Map<Row, i64>| v.iter().map(|(r, w)| (r.clone(), *w)).collect();
        if at == id || bugs::has(Bug::MixedView) {
            return Some((upto, list(&self.view)));
        }
        let i = self.past.iter().position(|p| p.before.0 == id)?;
        let mut view = self.view.clone();
        for (row, w) in self.past.range(i..).flat_map(|p| &p.changes) {
            add(&mut view, row, -w);
        }
        Some((self.past[i].before.1, list(&view)))
    }

    fn clean(&mut self, io: &mut dyn Io) -> Res<()> {
        for name in io.disk().list()? {
            if parse(&name).is_some_and(|id| !self.chain.contains(&id)) {
                io.disk().remove(&name)?;
            }
        }
        Ok(())
    }
}

impl Node for Worker {
    fn boot(&mut self, io: &mut dyn Io) -> Res<()> {
        self.timer(io, Timer::Beat)
    }

    fn on(&mut self, io: &mut dyn Io, from: usize, msg: Msg) -> Res<()> {
        match msg {
            Msg::Restore { run, to } if run > self.run => self.restore(io, run, to),
            Msg::Restore { run, .. } if run == self.run => {
                io.send(COORDINATOR, Msg::Ready { run });
                Ok(())
            }
            Msg::Start { run } if run == self.run && !self.reading => {
                self.reading = true;
                io.wake(0, Timer::Poll { run });
                Ok(())
            }
            Msg::Trigger { run, n, after } if run == self.run && self.reading && !self.broken => {
                if let Some(id) = after {
                    self.counts(io, id)?;
                }
                self.budget = self.job.timing.per_checkpoint;
                for i in 0..self.job.stages.len() {
                    if let Core::Scan { .. } = self.job.stages[i].core {
                        self.pass(io, i, n)?;
                    }
                }
                Ok(())
            }
            Msg::Commit { run, id } if run == self.run => self.counts(io, id),
            Msg::Rows { run, .. } | Msg::Barrier { run, .. }
                if (run == self.run || (bugs::has(Bug::NoFence) && self.run > 0)) && !self.broken =>
            {
                self.arrived(io, from, msg)
            }
            Msg::Read { ask, id } => {
                // Only the coordinator hands out this number, so the checkpoint counts.
                self.counts(io, id)?;
                let reply = match self.version(id) {
                    Some((upto, rows)) => Msg::Part { ask, id, upto, rows },
                    None => Msg::Gone { ask },
                };
                io.send(from, reply);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn timer(&mut self, io: &mut dyn Io, timer: Timer) -> Res<()> {
        match timer {
            Timer::Beat => {
                io.send(COORDINATOR, Msg::Beat { run: self.run, reading: self.reading });
                io.wake(self.job.timing.beat, Timer::Beat);
            }
            Timer::Poll { run } if run == self.run && self.reading && !self.broken => {
                let rest = if self.poll(io) { 0 } else { 1000 };
                io.wake(self.job.timing.poll + rest, Timer::Poll { run });
            }
            _ => {}
        }
        Ok(())
    }
}
