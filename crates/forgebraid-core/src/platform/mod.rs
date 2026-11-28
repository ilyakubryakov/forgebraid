//! Everything that depends on the operating system. The rest of the crate calls these
//! functions and types; each one is selected at compile time for the target.

pub(crate) mod dirs;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
mod windows_junction;
#[cfg(windows)]
pub use windows_junction::*;
#[cfg(windows)]
mod windows_processes;
#[cfg(windows)]
pub use windows_processes::*;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod fallback;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub use fallback::*;

/// How fully a check could run on this system. Anything but `Full` means the check did
/// not run completely, so an empty result must not be read as "nothing found".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// On Linux every check runs fully; the other variants come from the other backends.
#[cfg_attr(any(target_os = "linux", windows), allow(dead_code))]
pub enum Support {
    Full,
    Partial(&'static str),
    Unsupported(&'static str),
}

/// What identifies a file on its filesystem, as stored in plan files: on Unix the
/// device and inode numbers, on Windows the volume serial number and the file index.
pub type FileIdentity = (u64, u64);

/// A process whose working folder or an open file is inside a given folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub command: String,
    pub cwd: std::path::PathBuf,
}

/// What the read guard found about an opened descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedFile {
    /// The path the descriptor really refers to.
    Path(std::path::PathBuf),
    /// A pseudo filesystem or a descriptor whose path cannot be read back.
    Refused,
    /// This system cannot tell what the descriptor refers to.
    #[cfg_attr(
        any(target_os = "linux", target_os = "macos", windows),
        allow(dead_code)
    )]
    Unknown,
}
