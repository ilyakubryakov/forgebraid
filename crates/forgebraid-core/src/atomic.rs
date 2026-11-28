//! Replacing a file through a temporary file and rename, without losing what the
//! user cares about: its mode, group and extended attributes, a newer edit made
//! meanwhile, or a file that is not theirs to replace.

use std::path::Path;

/// Replacing the file by rename gives it a new owner and drops its ACL, so a file the
/// user could not write in place, or one owned by someone else, is left alone.
pub(crate) fn check_replaceable(target: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(target).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("it is not a regular file".into());
    }
    // SAFETY: geteuid has no preconditions and cannot fail.
    if metadata.uid() != unsafe { libc::geteuid() } {
        return Err("the file belongs to another user".into());
    }
    if metadata.nlink() > 1 {
        return Err("the file has other hard links, which a save would split from it".into());
    }
    let path = std::ffi::CString::new(target.as_os_str().as_bytes())
        .map_err(|_| "the path holds a NUL byte".to_owned())?;
    // SAFETY: the path is a valid NUL-terminated string.
    if unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0 {
        return Err("the file is read-only".into());
    }
    let folder = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes())
        .map_err(|_| "the path holds a NUL byte".to_owned())?;
    // SAFETY: the path is a valid NUL-terminated string.
    if unsafe { libc::access(folder.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
        return Err("its folder is read-only, so the file cannot be replaced".into());
    }
    Ok(())
}

pub(crate) struct DirLock {
    _file: std::fs::File,
}

impl DirLock {
    pub(crate) fn take(dir: &Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(dir)?;
        // SAFETY: the descriptor is open for the lifetime of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            Ok(Self { _file: file })
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

fn umask() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Umask:"))
                .and_then(|value| u32::from_str_radix(value.trim(), 8).ok())
        })
        .unwrap_or(0o022)
}

/// Reads a regular file. The type is checked on the opened descriptor, and the open
/// does not block, so a pipe put in place of the file cannot hang the reader.
pub(crate) fn read_regular(path: &Path) -> std::io::Result<Vec<u8>> {
    read_regular_limited(path, u64::MAX)
}

/// Like [`read_regular`], failing with `FileTooLarge` instead of reading more than
/// `limit` bytes, however much the file grows meanwhile.
pub(crate) fn read_regular_limited(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
    }
    Ok(bytes)
}

fn xattr_names(path: &Path) -> std::io::Result<Vec<std::ffi::CString>> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: the path is NUL-terminated and the buffer has the length passed.
    unsafe {
        let size = libc::llistxattr(path.as_ptr(), std::ptr::null_mut(), 0);
        if size < 0 {
            let error = std::io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::ENOTSUP) {
                Ok(Vec::new())
            } else {
                Err(error)
            };
        }
        let mut names = vec![0u8; size as usize];
        let size = libc::llistxattr(path.as_ptr(), names.as_mut_ptr().cast(), names.len());
        if size < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(names[..size as usize]
            .split(|&byte| byte == 0)
            .filter(|name| !name.is_empty())
            .filter_map(|name| std::ffi::CString::new(name).ok())
            .collect())
    }
}

/// Gives `to` exactly the extended attributes of `from`: copies them all, then removes
/// what `to` has beyond them, such as an ACL inherited from the folder's default ACL.
fn sync_xattrs(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    crate::moves::try_copy_xattrs(from, to)?;
    let wanted = xattr_names(from)?;
    let to_c = std::ffi::CString::new(to.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    for name in xattr_names(to)? {
        if !wanted.contains(&name) {
            // SAFETY: both strings are NUL-terminated.
            if unsafe { libc::lremovexattr(to_c.as_ptr(), name.as_ptr()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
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
    use std::os::unix::fs::PermissionsExt;
    let parent = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mode = std::fs::metadata(target)
        .map(|metadata| metadata.permissions().mode() & 0o7777)
        .unwrap_or(0o666 & !umask());
    let mut file = tempfile::Builder::new()
        .prefix(".forgebraid.")
        .tempfile_in(parent)?;
    file.write_all(bytes)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))?;
    if expected.is_some() {
        use std::os::unix::fs::MetadataExt;
        let original = std::fs::metadata(target)?;
        if file.as_file().metadata()?.gid() != original.gid() {
            std::os::unix::fs::fchown(file.as_file(), None, Some(original.gid()))?;
        }
        sync_xattrs(target, file.path())?;
    }
    file.as_file().sync_all()?;
    if let Some(link) = link {
        let still_points_here = match std::fs::canonicalize(link) {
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
            file.persist(target).map_err(|error| error.error)?;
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

    fn set_xattr(path: &Path, name: &str, value: &[u8]) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        let name = std::ffi::CString::new(name).unwrap();
        // SAFETY: both strings are NUL-terminated and the value length is passed.
        unsafe {
            libc::lsetxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            ) == 0
        }
    }

    #[test]
    fn attributes_end_up_exactly_like_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        let to = dir.path().join("to");
        std::fs::write(&from, "").unwrap();
        std::fs::write(&to, "").unwrap();
        if !set_xattr(&from, "user.kept", b"1") || !set_xattr(&to, "user.inherited", b"2") {
            return;
        }
        sync_xattrs(&from, &to).unwrap();
        let names: Vec<String> = xattr_names(&to)
            .unwrap()
            .into_iter()
            .map(|name| name.into_string().unwrap())
            .collect();
        assert_eq!(names, ["user.kept"]);
    }

    #[test]
    fn a_pipe_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: the path is a valid NUL-terminated string.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(read_regular(&fifo).is_err());
    }
}
