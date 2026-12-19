//! Shared domain identifiers and filesystem failures. No desktop dependencies.
use std::{io, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaskId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnapshotId(pub u64);

/// A node index is meaningful only within its originating snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId {
    pub snapshot: SnapshotId,
    pub index: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub operation: &'static str,
    pub target: PathBuf,
    pub reason: io::ErrorKind,
    pub retryable: bool,
}

impl Failure {
    /// Classify an OS failure without changing or decoding the original path.
    pub fn from_io(operation: &'static str, target: PathBuf, error: io::Error) -> Self {
        use io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
        let reason = error.kind();
        Self {
            operation,
            target,
            reason,
            retryable: matches!(reason, Interrupted | TimedOut | WouldBlock),
        }
    }
}

pub mod i18n;

mod scan;
pub use scan::*;

mod filter;
pub use filter::Filter;
