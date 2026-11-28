//! Stand-ins for the Linux-only pieces on other systems, until each gets its own
//! backend. Each one either does nothing harmful or reports that it is unsupported.

use std::fs::File;
use std::path::Path;

use super::{OpenedFile, Process, Support};

pub const PROC_ROOT: &str = "/proc";

pub fn rename_noreplace(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "renaming without replacing is not available on this system yet",
    ))
}

pub fn umask() -> u32 {
    0o022
}

pub fn try_copy_xattrs(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Ok(())
}

pub fn sync_xattrs(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Ok(())
}

pub fn processes_inside(_dir: &Path) -> (Vec<Process>, Support) {
    (
        Vec::new(),
        Support::Unsupported("listing processes is not available on this system yet"),
    )
}

pub fn is_pseudo_path(_path: &Path) -> bool {
    false
}

pub fn check_descriptor(_file: &File) -> std::io::Result<OpenedFile> {
    Ok(OpenedFile::Unknown)
}

/// Nothing to capture here: the umask is read from the process status when needed.
pub fn capture_umask() {}
