//! Replacing a file through a temporary file and rename, without losing what the
//! user cares about: its mode, group and extended attributes, a newer edit made
//! meanwhile, or a file that is not theirs to replace.

use std::path::Path;

use crate::platform;
pub(crate) use crate::platform::{DirLock, check_replaceable};

/// Reads a regular file. The type is checked on the opened descriptor, and the open
/// does not block, so a pipe put in place of the file cannot hang the reader.
pub(crate) fn read_regular(path: &Path) -> std::io::Result<Vec<u8>> {
    read_regular_limited(path, u64::MAX)
}

/// Like [`read_regular`], failing with `FileTooLarge` instead of reading more than
/// `limit` bytes, however much the file grows meanwhile.
pub(crate) fn read_regular_limited(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = platform::open_regular(path)?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
    }
    Ok(bytes)
}

pub(crate) enum WriteError {
    Changed,
    Io(std::io::Error),
}

impl From<std::io::Error> for WriteError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// `expected` is what was read under the lock; it is compared again right before the
/// rename, so an editor that saved meanwhile is not overwritten (a write landing
/// between that check and the rename is still lost; the lock only covers ForgeBraid).
/// `link` is the path the caller resolved to `target`; it is resolved again with the
/// final check, so a symlink pointed elsewhere meanwhile is not written through.
pub(crate) fn write_atomically(
    target: &Path,
    bytes: &[u8],
    expected: Option<&[u8]>,
    link: Option<&Path>,
) -> Result<(), WriteError> {
    use std::io::Write;
    let parent = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mode = std::fs::metadata(target)
        .map(|metadata| platform::file_mode(&metadata))
        .unwrap_or(0o666 & !platform::umask());
    let mut file = tempfile::Builder::new()
        .prefix(".forgebraid.")
        .tempfile_in(parent)?;
    file.write_all(bytes)?;
    platform::set_file_mode(file.as_file(), mode)?;
    if expected.is_some() {
        let original = std::fs::metadata(target)?;
        platform::match_group(file.as_file(), &original)?;
        platform::sync_xattrs(target, file.path())?;
    }
    file.as_file().sync_all()?;
    if let Some(link) = link {
        let still_points_here = match crate::platform::canonicalize(link) {
            Ok(resolved) => resolved == target,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                expected.is_none()
                    && link.symlink_metadata().is_err()
                    && std::path::absolute(link).ok().as_deref() == Some(target)
            }
            Err(_) => false,
        };
        if !still_points_here {
            return Err(WriteError::Changed);
        }
    }
    match expected {
        Some(expected) => {
            if read_regular(target).ok().as_deref() != Some(expected) {
                return Err(WriteError::Changed);
            }
            platform::persist_replacing(file, target)?;
        }
        None => match file.persist_noclobber(target) {
            Ok(_) => {}
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(WriteError::Changed);
            }
            Err(error) => return Err(error.error.into()),
        },
    }
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // FIFOs exist only on Unix.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: the path is a valid NUL-terminated string.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(read_regular(&fifo).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_device_name_is_not_read_or_created() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["NUL", "con.txt", "COM1", "lpt9.log", "AUX "] {
            assert!(read_regular(&dir.path().join(name)).is_err(), "{name}");
            assert!(crate::platform::create_new_private(&dir.path().join(name)).is_err());
        }
        assert!(read_regular(Path::new(r"\\.\pipe\forgebraid-test")).is_err());
        assert!(!crate::platform::is_device_name(std::ffi::OsStr::new(
            "console.md"
        )));
        assert!(!crate::platform::is_device_name(std::ffi::OsStr::new(
            "COM10"
        )));
    }

    #[test]
    fn replacing_keeps_the_file_and_its_attributes() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("notes.md");
        std::fs::write(&target, "old").unwrap();
        #[cfg(windows)]
        let hide = |path: &Path| {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: the string is NUL-terminated.
            unsafe {
                windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(
                    wide.as_ptr(),
                    windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN,
                )
            }
        };
        #[cfg(windows)]
        assert_ne!(hide(&target), 0);
        assert!(write_atomically(&target, b"new", Some(b"old"), None).is_ok());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            let attributes = std::fs::metadata(&target).unwrap().file_attributes();
            assert_ne!(
                attributes & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN,
                0
            );
            assert_eq!(
                attributes & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TEMPORARY,
                0
            );
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_folder_lock_is_exclusive_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let held = DirLock::take(dir.path()).unwrap();
        assert!(
            DirLock::try_take(dir.path(), std::time::Duration::from_millis(50))
                .unwrap()
                .is_none()
        );
        drop(held);
        let again = DirLock::try_take(dir.path(), std::time::Duration::from_millis(50)).unwrap();
        assert!(again.is_some());
        drop(again);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
