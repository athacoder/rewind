//! What the engine needs from a disk. Every call can fail, and after a failure the caller stops:
//! a process that goes on after a failed sync believes in data that is gone.

use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

/// The process is over. Either it was ended, or the disk failed and it must end itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop;

pub type Res<T> = Result<T, Stop>;

pub trait Disk {
    fn list(&mut self) -> Res<Vec<String>>;
    fn read(&mut self, name: &str) -> Res<Vec<u8>>;
    /// Adds to the end, and makes the file if there is none.
    fn append(&mut self, name: &str, data: &[u8]) -> Res<()>;
    fn truncate(&mut self, name: &str, len: usize) -> Res<()>;
    /// Until this returns, a power cut can lose or tear what was written to the file.
    fn sync(&mut self, name: &str) -> Res<()>;
    /// Until this returns, a power cut can undo making, renaming and removing files.
    fn sync_dir(&mut self) -> Res<()>;
    fn rename(&mut self, from: &str, to: &str) -> Res<()>;
    fn remove(&mut self, name: &str) -> Res<()>;
}

pub struct RealDisk {
    dir: PathBuf,
}

impl RealDisk {
    pub fn new(dir: PathBuf) -> std::io::Result<Self> {
        fs::create_dir_all(&dir)?;
        Ok(RealDisk { dir })
    }
}

fn stop<T>(what: &str, r: std::io::Result<T>) -> Res<T> {
    r.map_err(|e| {
        eprintln!("disk: {what}: {e}");
        Stop
    })
}

impl Disk for RealDisk {
    fn list(&mut self) -> Res<Vec<String>> {
        let entries = stop("list", fs::read_dir(&self.dir).and_then(|d| d.collect::<Result<Vec<_>, _>>()))?;
        let mut names: Vec<_> =
            entries.iter().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        Ok(names)
    }
    fn read(&mut self, name: &str) -> Res<Vec<u8>> {
        stop(name, fs::read(self.dir.join(name)))
    }
    fn append(&mut self, name: &str, data: &[u8]) -> Res<()> {
        let f = fs::OpenOptions::new().create(true).append(true).open(self.dir.join(name));
        stop(name, f.and_then(|mut f| f.write_all(data)))
    }
    fn truncate(&mut self, name: &str, len: usize) -> Res<()> {
        let f = fs::OpenOptions::new().write(true).open(self.dir.join(name));
        stop(name, f.and_then(|mut f| f.set_len(len as u64).and_then(|_| f.seek(SeekFrom::End(0)))))?;
        Ok(())
    }
    fn sync(&mut self, name: &str) -> Res<()> {
        let f = fs::OpenOptions::new().write(true).open(self.dir.join(name));
        stop(name, f.and_then(|f| f.sync_all()))
    }
    fn sync_dir(&mut self) -> Res<()> {
        // Windows has no call for this; NTFS writes names through its own journal.
        #[cfg(unix)]
        stop("folder", fs::File::open(&self.dir).and_then(|f| f.sync_all()))?;
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str) -> Res<()> {
        stop(from, fs::rename(self.dir.join(from), self.dir.join(to)))
    }
    fn remove(&mut self, name: &str) -> Res<()> {
        stop(name, fs::remove_file(self.dir.join(name)))
    }
}
