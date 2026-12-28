//! Someone who keeps asking for the result, and hands every answer to a judge.

use super::{COORDINATOR, Id, Io, Msg, Node, SharedJob, Timer};
use crate::disk::Res;
use crate::value::Change;

#[derive(Clone, Debug)]
pub struct Answer {
    pub id: Id,
    /// For each worker, how much of its input this covers.
    pub upto: Vec<u64>,
    pub rows: Vec<Change>,
}

pub struct Reader {
    job: SharedJob,
    every: u64,
    ask: u64,
    asked: u64,
    parts: Vec<Option<(u64, Vec<Change>)>>,
    pub answers: Vec<Answer>,
}

impl Reader {
    pub fn new(job: SharedJob, every: u64) -> Self {
        Reader { job, every, ask: 0, asked: 0, parts: vec![], answers: vec![] }
    }
}

impl Node for Reader {
    fn boot(&mut self, io: &mut dyn Io) -> Res<()> {
        self.timer(io, Timer::Ask)
    }

    fn on(&mut self, io: &mut dyn Io, from: usize, msg: Msg) -> Res<()> {
        match msg {
            Msg::Latest { ask, id: Some(id) } if ask == self.ask => {
                for w in 1..=self.job.workers {
                    io.send(w, Msg::Read { ask, id });
                }
            }
            Msg::Part { ask, id, upto, rows } if ask == self.ask => {
                self.parts[from - 1] = Some((upto, rows));
                if self.parts.iter().all(Option::is_some) {
                    let parts: Vec<_> = self.parts.drain(..).flatten().collect();
                    let upto = parts.iter().map(|p| p.0).collect();
                    let rows = parts.into_iter().flat_map(|p| p.1).collect();
                    self.answers.push(Answer { id, upto, rows });
                    self.asked = 0;
                }
            }
            Msg::Gone { ask } | Msg::Latest { ask, id: None } if ask == self.ask => self.asked = 0,
            _ => {}
        }
        Ok(())
    }

    fn timer(&mut self, io: &mut dyn Io, _: Timer) -> Res<()> {
        // One question at a time. One that nobody answers is given up.
        if self.asked == 0 || io.now() - self.asked > self.job.timing.remember {
            self.ask += 1;
            self.asked = io.now().max(1);
            self.parts = vec![None; self.job.workers];
            io.send(COORDINATOR, Msg::Ask { ask: self.ask });
        }
        io.wake(self.every, Timer::Ask);
        Ok(())
    }
}
