//! Read-only Linux filesystem probes.
use diskcleaner_core::Failure;
use std::{fs, path::Path};

/// Check directory access without enumerating entries. Errors preserve OS reason codes.
pub fn check_directory(path: &Path) -> Result<(), Failure> {
    fs::read_dir(path)
        .map(drop)
        .map_err(|err| Failure::from_io("read_dir", path.into(), err))
}

/// True when running inside a Flatpak sandbox. The sandbox blocks the privileged
/// helper (pkexec), systemd user units, and host package tools, so those scopes are
/// reported as unavailable with a reason instead of being attempted.
pub fn flatpak_sandbox() -> bool {
    sandbox_marker(Path::new("/.flatpak-info"))
}
fn sandbox_marker(marker: &Path) -> bool {
    marker.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sandbox_depends_only_on_the_marker_file() {
        let marker = std::env::temp_dir().join(format!("dc-flatpak-marker-{}", std::process::id()));
        let _ = fs::remove_file(&marker);
        assert!(!sandbox_marker(&marker));
        fs::write(&marker, b"").unwrap();
        assert!(sandbox_marker(&marker));
        fs::remove_file(marker).unwrap();
    }
}

mod scanner;
pub use scanner::*;

mod extents;

pub mod cleanup;
pub mod duplicates;
pub mod special;

pub mod history;
pub mod schedule;
