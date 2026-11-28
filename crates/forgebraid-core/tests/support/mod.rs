#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// An absolute path on every system from a Unix-style one: `/p/x` stays as it is on
/// Unix and becomes `C:\p\x` on Windows.
pub fn abs(unix: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:{}", unix.replace('/', "\\")))
    } else {
        PathBuf::from(unix)
    }
}

pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    {
        let target = PathBuf::from(target.to_string_lossy().replace('/', "\\"));
        let base = link.parent().unwrap_or(Path::new("."));
        if base.join(&target).is_dir() {
            std::os::windows::fs::symlink_dir(&target, link)
        } else {
            std::os::windows::fs::symlink_file(&target, link)
        }
    }
}

pub fn set_read_only(path: &Path, read_only: bool) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(read_only);
    std::fs::set_permissions(path, permissions).unwrap();
}

/// Root ignores file permissions, so permission tests skip themselves as root.
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    false
}

/// A relative path written with `/` as this system writes it.
pub fn native(relative: &str) -> String {
    relative.replace('/', std::path::MAIN_SEPARATOR_STR)
}
