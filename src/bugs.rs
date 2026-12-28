//! Mistakes that can be switched on, to measure which kind of test finds them. Each one changes a
//! single decision in the engine. They are chosen per thread, so simulations do not disturb each other.

use std::cell::Cell;

macro_rules! bugs {
    ($($name:ident, $id:literal, $group:ident, $text:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Bug { $($name),* }
        impl Bug {
            pub const ALL: &[Bug] = &[$(Bug::$name),*];
            pub fn id(self) -> &'static str { match self { $(Bug::$name => $id),* } }
            pub fn text(self) -> &'static str { match self { $(Bug::$name => $text),* } }
            pub fn group(self) -> Group { match self { $(Bug::$name => Group::$group),* } }
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Query,
    Protocol,
    Disk,
}

impl Group {
    pub fn id(self) -> &'static str {
        match self {
            Group::Query => "query",
            Group::Protocol => "protocol",
            Group::Disk => "disk",
        }
    }
}

bugs! {
    MinForgets, "min-forgets", Query, "When the smallest value is deleted, MIN keeps showing it";
    EmptyGroupStays, "empty-group-stays", Query, "A group whose last row is deleted stays in the result";
    NoRowForEmpty, "no-row-for-empty", Query, "COUNT over no rows gives no row, not 0";
    LeftJoinForgets, "left-join-forgets", Query, "When the last match is deleted, a LEFT JOIN row does not come back";
    FilterUnderLeftJoin, "filter-under-left-join", Query, "A WHERE on the right table runs before the LEFT JOIN, not after";
    NoAlignment, "no-alignment", Protocol, "A worker saves its state at the first barrier, not after the last";
    LateState, "late-state", Protocol, "State is copied when the file is written, not when the barrier passes";
    LateOffsets, "late-offsets", Protocol, "The input position is copied when the file is written, not at the barrier";
    NoFence, "no-fence", Protocol, "Messages from before a restart are accepted after it";
    GapIgnored, "gap-ignored", Protocol, "A lost message between workers goes unnoticed";
    KeepsMemory, "keeps-memory", Protocol, "A worker that stayed alive keeps its memory when others go back";
    EarlyView, "early-view", Protocol, "Readers see a result before all workers have saved it";
    MixedView, "mixed-view", Protocol, "A reader gets each worker's newest result, though they differ in age";
    EarlyDelete, "early-delete", Protocol, "Old files are deleted when the new one is written, not when it counts";
    NoFileSync, "no-file-sync", Disk, "The saved state is not synced before it is reported";
    NoFolderSync, "no-folder-sync", Disk, "The file is synced, the folder that names it is not";
    NoCommitSync, "no-commit-sync", Disk, "The decision that a checkpoint counts is sent before it is synced";
    SyncsAgain, "syncs-again", Disk, "After a restart the old log is synced again, not written anew, so a failed sync or an unsaved rename stays lost";
    TornTail, "torn-tail", Disk, "A half-written record is left at the end of the log, and new ones follow it";
    RenameFirst, "rename-first", Disk, "The compacted log replaces the old one before it is synced";
    RetriesSync, "retries-sync", Disk, "A failed sync is tried again until it says yes";
    ReusesNumber, "reuses-number", Disk, "The number of a restart is used before it is saved";
}

impl Bug {
    pub fn named(id: &str) -> Option<Bug> {
        Bug::ALL.iter().copied().find(|b| b.id() == id)
    }
}

thread_local!(static ACTIVE: Cell<Option<Bug>> = const { Cell::new(None) });

pub fn set(bug: Option<Bug>) {
    ACTIVE.set(bug);
}

/// Is this mistake switched on?
#[inline]
pub fn has(bug: Bug) -> bool {
    ACTIVE.get() == Some(bug)
}
