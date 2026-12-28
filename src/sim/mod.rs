//! A whole cluster in one thread. Time, network, disks and chance all come from one seed.

pub mod disk;
pub mod judge;
pub mod setup;
pub mod shrink;
pub mod world;

pub use judge::Wrong;
pub use setup::{Fault, Setup, Style, What};
pub use world::{Event, Flight, Outcome, run};
