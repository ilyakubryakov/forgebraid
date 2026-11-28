//! Linux only: renameat2, the l*xattr calls, procfs and fstatfs.

use std::ffi::CString;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::{OpenedFile, Process, Support};

/// Where the kernel's process table is mounted.
pub const PROC_ROOT: &str = "/proc";

/// Renames `from` to `to`, failing instead of replacing anything already at `to`.
pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    let from_c = CString::new(from.as_os_str().as_bytes())?;
    let to_c = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both pointers are valid NUL-terminated strings for the duration of the call.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The umask of this process, read without changing it.
pub fn umask() -> u32 {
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

/// The value of one attribute. A value that grows between sizing and reading (ERANGE)
/// is read again; the buffer is never empty and the length is checked before use.
fn read_xattr(path: &CString, name: &CString) -> std::io::Result<Vec<u8>> {
    for _ in 0..4 {
        // SAFETY: a null buffer asks only for the size.
        let size =
            unsafe { libc::lgetxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
        if size < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut value = vec![0u8; size as usize + 64];
        // SAFETY: the buffer holds `value.len()` bytes.
        let read = unsafe {
            libc::lgetxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            )
        };
        if read >= 0 && (read as usize) <= value.len() {
            value.truncate(read as usize);
            return Ok(value);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ERANGE) {
            return Err(error);
        }
    }
    Err(std::io::Error::from_raw_os_error(libc::ERANGE))
}

/// Copies every extended attribute, ACLs included. Every attribute is tried; the
/// first failure is returned at the end.
pub fn try_copy_xattrs(from: &Path, to: &Path) -> std::io::Result<()> {
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let from_c = CString::new(from.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let to_c = CString::new(to.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let mut first_error = None;
    for name in xattr_names(from)? {
        let value = match read_xattr(&from_c, &name) {
            Ok(value) => value,
            Err(error) => {
                first_error.get_or_insert(error);
                continue;
            }
        };
        // SAFETY: the strings are NUL-terminated and `value` holds `value.len()` bytes.
        let set = unsafe {
            libc::lsetxattr(
                to_c.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        if set != 0 {
            first_error.get_or_insert_with(std::io::Error::last_os_error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

pub fn xattr_names(path: &Path) -> std::io::Result<Vec<CString>> {
    let path = CString::new(path.as_os_str().as_bytes())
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
        if size == 0 {
            return Ok(Vec::new());
        }
        // An attribute added between the two calls makes the list longer than the buffer
        // (ERANGE); a little headroom and one retry cover that.
        let mut names = vec![0u8; size as usize + 256];
        let mut size = libc::llistxattr(path.as_ptr(), names.as_mut_ptr().cast(), names.len());
        if size < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ERANGE) {
            let wanted = libc::llistxattr(path.as_ptr(), std::ptr::null_mut(), 0);
            if wanted < 0 {
                return Err(std::io::Error::last_os_error());
            }
            names = vec![0u8; wanted as usize + 256];
            size = libc::llistxattr(path.as_ptr(), names.as_mut_ptr().cast(), names.len());
        }
        if size < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(names[..size as usize]
            .split(|&byte| byte == 0)
            .filter(|name| !name.is_empty())
            .filter_map(|name| CString::new(name).ok())
            .collect())
    }
}

/// Gives `to` exactly the extended attributes of `from`: copies them all, then removes
/// what `to` has beyond them, such as an ACL inherited from the folder's default ACL.
pub fn sync_xattrs(from: &Path, to: &Path) -> std::io::Result<()> {
    try_copy_xattrs(from, to)?;
    let wanted = xattr_names(from)?;
    let to_c = CString::new(to.as_os_str().as_bytes())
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

/// Processes, other than this one, whose working folder or an open file is inside
/// `dir`, sorted by pid.
pub fn processes_inside(dir: &Path) -> (Vec<Process>, Support) {
    use std::os::unix::fs::MetadataExt;
    let own = std::process::id();
    let mounted = Path::new(PROC_ROOT).join("self").exists();
    let Some(entries) = std::fs::read_dir(PROC_ROOT).ok().filter(|_| mounted) else {
        return (
            Vec::new(),
            Support::Unsupported("the process list in /proc could not be read"),
        );
    };
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    // A process that ended meanwhile is gone, not hidden; anything else about one of
    // this user's processes means the check did not see everything.
    let hidden = |error: &std::io::Error| error.kind() != std::io::ErrorKind::NotFound;
    let mut skipped = false;
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own {
            continue;
        }
        let mine = entry.metadata().is_ok_and(|metadata| metadata.uid() == uid);
        let cwd = match std::fs::read_link(entry.path().join("cwd")) {
            Ok(cwd) => Some(cwd),
            Err(error) => {
                skipped |= mine && hidden(&error);
                None
            }
        };
        let inside = match &cwd {
            Some(cwd) if cwd.starts_with(dir) => Some(cwd.clone()),
            _ => match std::fs::read_dir(entry.path().join("fd")) {
                Ok(fds) => {
                    let mut hit = None;
                    for fd in fds {
                        match fd.and_then(|fd| std::fs::read_link(fd.path())) {
                            Ok(target) if target.starts_with(dir) => {
                                hit = Some(target);
                                break;
                            }
                            Ok(_) => {}
                            Err(error) => skipped |= mine && hidden(&error),
                        }
                    }
                    hit
                }
                Err(error) => {
                    skipped |= mine && hidden(&error);
                    None
                }
            },
        };
        if let Some(cwd) = inside {
            // The short name only: the command line can carry secrets, and the
            // description ends up in a saved plan.
            let command = std::fs::read_to_string(entry.path().join("comm"))
                .map(|name| name.trim_end().to_owned())
                .unwrap_or_default();
            found.push(Process { pid, command, cwd });
        }
    }
    found.sort_by_key(|process| process.pid);
    let support = if skipped {
        Support::Partial(
            "some of this user's processes are protected from inspection, such as hardened \
             services",
        )
    } else {
        Support::Full
    };
    (found, support)
}

/// Paths under the kernel's pseudo filesystems, which are never read as data.
pub fn is_pseudo_path(path: &Path) -> bool {
    path.starts_with(PROC_ROOT) || path.starts_with("/sys")
}

/// Checks an opened descriptor: refuses pseudo filesystems and reports the path the
/// descriptor really refers to, so a path swapped after the check is caught.
pub fn check_descriptor(file: &File) -> std::io::Result<OpenedFile> {
    use std::os::fd::AsRawFd;
    let descriptor = file.as_raw_fd();
    // SAFETY: statfs is plain data, and fstatfs fills it for an open descriptor.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(descriptor, &mut stat) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let magic = i128::from(stat.f_type);
    let pseudo = [
        libc::PROC_SUPER_MAGIC,
        libc::SYSFS_MAGIC,
        libc::DEBUGFS_MAGIC,
        libc::SECURITYFS_MAGIC,
    ];
    if pseudo.into_iter().any(|kind| i128::from(kind) == magic) {
        return Ok(OpenedFile::Refused);
    }
    Ok(
        match std::fs::read_link(format!("{PROC_ROOT}/self/fd/{descriptor}")) {
            Ok(opened) => OpenedFile::Path(opened),
            Err(_) => OpenedFile::Refused,
        },
    )
}

/// Nothing to capture here: the umask is read from the process status when needed.
pub fn capture_umask() {}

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
        // Labels the system puts on every file (security.selinux) are on both sides.
        let names = |path: &Path| {
            let mut names: Vec<String> = xattr_names(path)
                .unwrap()
                .into_iter()
                .map(|name| name.into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        assert_eq!(names(&to), names(&from));
        assert!(names(&to).contains(&"user.kept".to_owned()));
        assert!(!names(&to).contains(&"user.inherited".to_owned()));
    }
}
