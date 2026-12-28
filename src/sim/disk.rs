//! A disk that forgets. It keeps what the process sees apart from what would survive a power cut.

use std::collections::BTreeMap;

use crate::disk::{Disk, Res, Stop};
use crate::value::Rng;

const SECTOR: usize = 512;

#[derive(Clone, Default)]
struct File {
    seen: Vec<u8>,
    safe: Vec<u8>,
    /// The system believes that everything below this length is saved.
    clean: usize,
}

/// What stops the process at a disk call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trip {
    Kill,
    Power,
    /// The next sync reports an error, and the data it should have saved is lost.
    BadSync,
}

pub struct SimDisk {
    files: Vec<File>,
    names: BTreeMap<String, usize>,
    safe_names: BTreeMap<String, usize>,
    /// Changes to names since the last folder sync, oldest first.
    pending: Vec<BTreeMap<String, usize>>,
    rng: Rng,
    /// Calls left until something happens.
    fuse: Option<(u32, Trip)>,
    pub tripped: Option<Trip>,
    /// A sync has just failed. For the timeline, which clears it.
    pub sync_failed: bool,
    pub calls: u64,
    pub syncs: u64,
}

impl SimDisk {
    pub fn new(rng: Rng) -> Self {
        SimDisk {
            files: vec![],
            names: BTreeMap::new(),
            safe_names: BTreeMap::new(),
            pending: vec![],
            rng,
            fuse: None,
            tripped: None,
            sync_failed: false,
            calls: 0,
            syncs: 0,
        }
    }

    pub fn arm(&mut self, calls: u32, trip: Trip) {
        self.fuse = Some((calls, trip));
    }

    /// Called when the process is gone. A killed process leaves its writes with the operating
    /// system, so they stay. A power cut keeps only part of what was not synced.
    pub fn after_crash(&mut self, power: bool) {
        self.fuse = None;
        self.tripped = None;
        if !power {
            return;
        }
        // Names are journalled in order: some number of the latest changes is lost.
        let kept = self.rng.below(self.pending.len() as u64 + 1) as usize;
        if kept > 0 {
            self.safe_names = self.pending[kept - 1].clone();
        }
        self.pending.clear();
        self.names = self.safe_names.clone();
        for &i in self.names.values() {
            let f = &mut self.files[i];
            if f.seen != f.safe {
                f.seen = survive(&mut self.rng, f);
            }
            f.safe = f.seen.clone();
            f.clean = f.seen.len();
        }
    }

    fn step(&mut self) -> Res<()> {
        self.calls += 1;
        if self.tripped.is_some() {
            return Err(Stop);
        }
        if let Some((left, trip)) = &mut self.fuse {
            if *left == 0 && *trip != Trip::BadSync {
                self.tripped = Some(*trip);
                return Err(Stop);
            }
            *left = left.saturating_sub(1);
        }
        Ok(())
    }

    fn renamed(&mut self) {
        self.pending.push(self.names.clone());
    }

    fn at(&self, name: &str) -> usize {
        *self.names.get(name).unwrap_or_else(|| panic!("no file called {name}"))
    }
}

/// The file as found after a power cut. Unsynced sectors reach the disk in any order, so a later
/// one can be there while an earlier one is a hole of zeros.
fn survive(rng: &mut Rng, f: &File) -> Vec<u8> {
    if rng.chance(30) {
        return f.safe.clone();
    }
    let same = f.clean.min(f.safe.len()).min(f.seen.len());
    let end = same + rng.below((f.seen.len() - same) as u64 + 1) as usize;
    let mut out = f.safe[..same].to_vec();
    out.extend_from_slice(&f.seen[same..end]);
    if rng.chance(50) {
        let mut at = same;
        while at < end {
            let next = ((at / SECTOR + 1) * SECTOR).min(end);
            if rng.chance(40) {
                for (i, b) in out[at..next].iter_mut().enumerate() {
                    *b = f.safe.get(at + i).copied().unwrap_or(0);
                }
            }
            at = next;
        }
    }
    out
}

impl Disk for SimDisk {
    fn list(&mut self) -> Res<Vec<String>> {
        self.step()?;
        Ok(self.names.keys().cloned().collect())
    }
    fn read(&mut self, name: &str) -> Res<Vec<u8>> {
        self.step()?;
        Ok(self.files[self.at(name)].seen.clone())
    }
    fn append(&mut self, name: &str, data: &[u8]) -> Res<()> {
        // Dying inside a write leaves the first part of it.
        let whole = self.step().is_ok();
        let n = if whole { data.len() } else { self.rng.below(data.len() as u64 + 1) as usize };
        if !whole && !self.names.contains_key(name) {
            return Err(Stop);
        }
        if !self.names.contains_key(name) {
            self.files.push(File::default());
            self.names.insert(name.into(), self.files.len() - 1);
            self.renamed();
        }
        let i = self.at(name);
        self.files[i].seen.extend_from_slice(&data[..n]);
        if whole { Ok(()) } else { Err(Stop) }
    }
    fn truncate(&mut self, name: &str, len: usize) -> Res<()> {
        self.step()?;
        let i = self.at(name);
        let f = &mut self.files[i];
        f.seen.truncate(len);
        f.clean = f.clean.min(len);
        Ok(())
    }
    fn sync(&mut self, name: &str) -> Res<()> {
        self.step()?;
        let i = self.at(name);
        let f = &mut self.files[i];
        if let Some((0, Trip::BadSync)) = self.fuse {
            // Linux marks the pages clean after an error, so a second sync succeeds and saves
            // nothing. See https://www.usenix.org/conference/atc20/presentation/rebello
            f.clean = f.seen.len();
            self.fuse = None;
            self.sync_failed = true;
            return Err(Stop);
        }
        self.syncs += 1;
        // Only what is not marked clean is written. What a failed sync lost stays a hole for good.
        f.safe.resize(f.clean, 0);
        f.safe.extend_from_slice(&f.seen[f.clean..]);
        f.clean = f.seen.len();
        Ok(())
    }
    fn sync_dir(&mut self) -> Res<()> {
        self.step()?;
        self.syncs += 1;
        self.safe_names = self.names.clone();
        self.pending.clear();
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str) -> Res<()> {
        self.step()?;
        let i = self.names.remove(from).unwrap_or_else(|| panic!("no file called {from}"));
        self.names.insert(to.into(), i);
        self.renamed();
        Ok(())
    }
    fn remove(&mut self, name: &str) -> Res<()> {
        self.step()?;
        self.names.remove(name).unwrap_or_else(|| panic!("no file called {name}"));
        self.renamed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn outcomes(power: bool, run: impl Fn(&mut SimDisk)) -> BTreeSet<Option<Vec<u8>>> {
        (0..400)
            .map(|s| {
                let mut d = SimDisk::new(Rng::new(s));
                run(&mut d);
                d.after_crash(power);
                let there = d.list().unwrap().contains(&"a".to_string());
                there.then(|| d.read("a").unwrap())
            })
            .collect()
    }

    #[test]
    fn a_kill_keeps_everything_and_a_power_cut_does_not() {
        let write = |d: &mut SimDisk| d.append("a", b"hello").unwrap();
        assert_eq!(outcomes(false, write), [Some(b"hello".to_vec())].into());
        let cut = outcomes(true, write);
        assert!(cut.contains(&None), "the name was never synced");
        assert!(cut.contains(&Some(b"hello".to_vec())), "but it may be there");
        assert!(cut.contains(&Some(b"he".to_vec())), "or half of it");
        assert!(cut.contains(&Some(vec![0; 5])), "or a hole");
    }

    #[test]
    fn a_synced_file_needs_its_name_synced_too() {
        let file = |d: &mut SimDisk| {
            d.append("a", b"hello").unwrap();
            d.sync("a").unwrap();
        };
        assert_eq!(outcomes(true, file), [None, Some(b"hello".to_vec())].into());
        let both = |d: &mut SimDisk| {
            file(d);
            d.sync_dir().unwrap();
        };
        assert_eq!(outcomes(true, both), [Some(b"hello".to_vec())].into());
    }

    #[test]
    fn a_rename_is_all_or_nothing() {
        let swap = |d: &mut SimDisk| {
            d.append("a", b"old").unwrap();
            d.sync("a").unwrap();
            d.sync_dir().unwrap();
            d.append("b", b"new").unwrap();
            d.sync("b").unwrap();
            d.rename("b", "a").unwrap();
        };
        assert_eq!(outcomes(true, swap), [Some(b"old".to_vec()), Some(b"new".to_vec())].into());
    }

    #[test]
    fn after_a_failed_sync_the_next_one_lies() {
        let retry = |d: &mut SimDisk| {
            d.append("a", b"1").unwrap();
            d.sync_dir().unwrap();
            d.sync("a").unwrap();
            d.append("a", b"2").unwrap();
            d.arm(0, Trip::BadSync);
            assert!(d.sync("a").is_err());
            for more in [b"3", b"4"] {
                d.append("a", more).unwrap();
                assert!(d.sync("a").is_ok());
            }
        };
        assert_eq!(outcomes(true, retry), [Some(b"1\x0034".to_vec())].into());
    }

    #[test]
    fn a_fuse_ends_the_process_inside_a_write() {
        let mut seen = BTreeSet::new();
        for s in 0..200 {
            let mut d = SimDisk::new(Rng::new(s));
            d.append("a", b"x").unwrap();
            d.arm(1, Trip::Kill);
            d.append("a", b"1").unwrap();
            assert_eq!(d.append("a", b"23"), Err(Stop));
            assert_eq!(d.sync("a"), Err(Stop), "nothing works after the end");
            d.after_crash(false);
            seen.insert(d.read("a").unwrap());
        }
        assert_eq!(seen, [b"x1".to_vec(), b"x12".to_vec(), b"x123".to_vec()].into());
    }
}
