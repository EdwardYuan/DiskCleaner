//! Read-only Linux filesystem probes.
use diskcleaner_core::Failure;
use std::{fs, path::Path};

/// Check directory access without enumerating entries. Errors preserve OS reason codes.
pub fn check_directory(path: &Path) -> Result<(), Failure> {
    fs::read_dir(path)
        .map(drop)
        .map_err(|err| Failure::from_io("read_dir", path.into(), err))
}

mod scanner;
pub use scanner::*;

pub mod cleanup;
pub mod duplicates;
pub mod special;

pub mod history;
pub mod schedule;
