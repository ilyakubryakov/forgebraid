pub mod agents;
pub mod args;
mod atomic;
pub mod config;
pub mod create;
pub mod detect;
pub mod discovery;
pub mod editor;
pub mod fleetwright;
pub mod git;
pub mod git_ops;
pub mod git_tools;
pub mod hub;
mod login_path;
mod lossy;
pub mod moves;
mod pathforms;
mod platform;
pub mod references;
pub mod remote;
pub mod remove;
pub mod review;
pub mod selfbuild;
pub mod tags;
pub mod textfile;
pub mod tree;

pub use config::Config;
pub use discovery::{Catalogue, Project, ScanOptions, scan};
pub use platform::{FileIdentity, Support, canonicalize, command, detach, file_identity};

/// Call first thing in `main`, before other threads or children exist: on macOS the
/// umask can only be read by setting it, which is process-wide.
pub fn startup() {
    platform::capture_umask();
}

/// On macOS, merges the login shell's `PATH` into this process, which the Finder and the
/// Dock start with a minimal one; does nothing elsewhere. The GUI calls it right after
/// [`startup`].
///
/// # Safety
///
/// Changes the environment of this process: call it before any other thread exists.
pub unsafe fn import_login_path() {
    // SAFETY: forwarded to the caller.
    unsafe { login_path::import() }
}
