#![allow(dead_code)]

use std::path::Path;

pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    {
        let target = std::path::PathBuf::from(target.to_string_lossy().replace('/', "\\"));
        let base = link.parent().unwrap_or(Path::new("."));
        if base.join(&target).is_dir() {
            std::os::windows::fs::symlink_dir(&target, link)
        } else {
            std::os::windows::fs::symlink_file(&target, link)
        }
    }
}

/// A relative path written with `/` as this system writes it.
pub fn native(relative: &str) -> String {
    relative.replace('/', std::path::MAIN_SEPARATOR_STR)
}
