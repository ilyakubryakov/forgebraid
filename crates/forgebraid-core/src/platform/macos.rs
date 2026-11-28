//! macOS only: renamex_np, the xattr calls with XATTR_NOFOLLOW, libproc and F_GETPATH.

use std::ffi::{CStr, CString, c_int, c_void};
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::{OpenedFile, Process, Support};

/// There is no procfs on macOS: the hub's process table finds nothing at this path and
/// reports live session detection as unavailable.
pub const PROC_ROOT: &str = "/proc";

/// Renames `from` to `to`, failing instead of replacing anything already at `to`.
pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    let from_c = CString::new(from.as_os_str().as_bytes())?;
    let to_c = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both pointers are valid NUL-terminated strings for the duration of the call.
    let result = unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The umask of this process. macOS can only read the umask by setting it, and it is
/// process-wide: a file another thread creates in that instant gets the temporary
/// value. So it is read only once, and the temporary value is the private 077, which
/// can only make such a file stricter. A umask changed later is not seen.
pub fn umask() -> u32 {
    static UMASK: OnceLock<u32> = OnceLock::new();
    *UMASK.get_or_init(|| {
        // SAFETY: umask has no preconditions; the old value is restored right away.
        unsafe {
            let old = libc::umask(0o077);
            libc::umask(old);
            u32::from(old)
        }
    })
}

fn c_path(path: &Path) -> std::io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
}

/// Copies what extended attributes it can and ignores failures.
pub fn copy_xattrs(from: &Path, to: &Path) {
    let _ = try_copy_xattrs(from, to);
}

/// Copies every extended attribute. Every attribute is tried; the first failure is
/// returned at the end.
pub fn try_copy_xattrs(from: &Path, to: &Path) -> std::io::Result<()> {
    let from_c = c_path(from)?;
    let to_c = c_path(to)?;
    let mut first_error = None;
    for name in xattr_names(from)? {
        // SAFETY: the strings are NUL-terminated and the buffer has the length passed.
        unsafe {
            let length = libc::getxattr(
                from_c.as_ptr(),
                name.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
                libc::XATTR_NOFOLLOW,
            );
            if length < 0 {
                first_error.get_or_insert_with(std::io::Error::last_os_error);
                continue;
            }
            let mut value = vec![0u8; length as usize];
            let length = libc::getxattr(
                from_c.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                libc::XATTR_NOFOLLOW,
            );
            if length < 0 {
                first_error.get_or_insert_with(std::io::Error::last_os_error);
                continue;
            }
            if libc::setxattr(
                to_c.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                length as usize,
                0,
                libc::XATTR_NOFOLLOW,
            ) != 0
            {
                first_error.get_or_insert_with(std::io::Error::last_os_error);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

pub fn xattr_names(path: &Path) -> std::io::Result<Vec<CString>> {
    let path = c_path(path)?;
    // SAFETY: the path is NUL-terminated and the buffer has the length passed.
    unsafe {
        let size = libc::listxattr(path.as_ptr(), std::ptr::null_mut(), 0, libc::XATTR_NOFOLLOW);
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
        let mut names = vec![0u8; size as usize];
        let size = libc::listxattr(
            path.as_ptr(),
            names.as_mut_ptr().cast(),
            names.len(),
            libc::XATTR_NOFOLLOW,
        );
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
/// what `to` has beyond them.
pub fn sync_xattrs(from: &Path, to: &Path) -> std::io::Result<()> {
    try_copy_xattrs(from, to)?;
    let wanted = xattr_names(from)?;
    let to_c = c_path(to)?;
    for name in xattr_names(to)? {
        if !wanted.contains(&name) {
            // SAFETY: both strings are NUL-terminated.
            if unsafe { libc::removexattr(to_c.as_ptr(), name.as_ptr(), libc::XATTR_NOFOLLOW) } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

const PROC_PIDFDVNODEPATHINFO: c_int = 2;
const MAXPATHLEN: usize = 1024;

#[repr(C)]
struct ProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: libc::off_t,
    fi_type: i32,
    fi_guardflags: u32,
}

#[repr(C)]
struct VnodeFdInfoWithPath {
    pfi: ProcFileInfo,
    pvip: libc::vnode_info_path,
}

fn last_errno() -> Option<i32> {
    std::io::Error::last_os_error().raw_os_error()
}

/// libproc returns 0 both for an error and for an empty answer, so errno is cleared
/// first to tell them apart.
fn clear_errno() {
    // SAFETY: __error returns the calling thread's errno location.
    unsafe { *libc::__error() = 0 };
}

fn failed() -> bool {
    last_errno().is_some_and(|errno| errno != 0)
}

/// Fills `value` with one `proc_pidinfo` flavor; `false` when the call failed.
fn pid_info<T>(pid: c_int, flavor: c_int, value: &mut T) -> bool {
    let size = std::mem::size_of::<T>() as c_int;
    // SAFETY: the buffer is `value` itself and its size is passed.
    unsafe { libc::proc_pidinfo(pid, flavor, 0, (value as *mut T).cast::<c_void>(), size) == size }
}

fn vnode_path(path: &libc::vnode_info_path) -> PathBuf {
    // SAFETY: vip_path is a MAXPATHLEN byte array the kernel fills with a C string.
    let bytes: &[u8; MAXPATHLEN] = unsafe { &*(&raw const path.vip_path).cast() };
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(MAXPATHLEN);
    super::path_from_bytes(&bytes[..end])
}

fn all_pids() -> Option<Vec<c_int>> {
    // SAFETY: a null buffer asks only for the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return None;
    }
    let mut pids = vec![0 as c_int; count as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<c_int>()) as c_int;
    // SAFETY: the buffer holds `bytes` bytes.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if count <= 0 {
        return None;
    }
    pids.truncate(count as usize);
    Some(pids)
}

/// The paths of the files `pid` has open; the error is the errno of the failed call,
/// or `None` when the list may have been cut short.
fn open_vnode_paths(pid: c_int) -> Result<Vec<PathBuf>, Option<i32>> {
    clear_errno();
    // SAFETY: a null buffer asks only for the size the descriptor list needs.
    let needed =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if needed < 0 || (needed == 0 && failed()) {
        return Err(last_errno());
    }
    let slack = 32 * std::mem::size_of::<libc::proc_fdinfo>();
    let capacity = (needed as usize + slack) / std::mem::size_of::<libc::proc_fdinfo>();
    let mut fds: Vec<libc::proc_fdinfo> = Vec::with_capacity(capacity);
    let bytes = (capacity * std::mem::size_of::<libc::proc_fdinfo>()) as c_int;
    clear_errno();
    // SAFETY: the buffer has room for `capacity` entries, which is `bytes` bytes.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            bytes,
        )
    };
    if filled < 0 || (filled == 0 && failed()) {
        return Err(last_errno());
    }
    if filled >= bytes {
        return Err(None);
    }
    // SAFETY: the kernel wrote `filled` bytes of whole proc_fdinfo entries.
    unsafe { fds.set_len(filled as usize / std::mem::size_of::<libc::proc_fdinfo>()) };
    let mut paths = Vec::new();
    for fd in fds
        .iter()
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
    {
        // SAFETY: the struct is plain data and its size is passed.
        let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<VnodeFdInfoWithPath>() as c_int;
        // SAFETY: the buffer is `info` and its size is passed.
        let got = unsafe {
            libc::proc_pidfdinfo(
                pid,
                fd.proc_fd,
                PROC_PIDFDVNODEPATHINFO,
                (&raw mut info).cast(),
                size,
            )
        };
        if got == size {
            paths.push(vnode_path(&info.pvip));
        } else {
            match last_errno() {
                Some(libc::EBADF) => {}
                errno => return Err(errno),
            }
        }
    }
    Ok(paths)
}

/// The arguments of `pid` from KERN_PROCARGS2: argc, the executable path, padding,
/// then argc NUL-terminated arguments.
fn command_of(pid: c_int) -> String {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: a null buffer asks only for the size.
    let sized = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let mut buffer = vec![0u8; size];
    // SAFETY: the buffer holds `size` bytes.
    let read = sized == 0
        && unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
    if read && size > std::mem::size_of::<c_int>() {
        buffer.truncate(size);
        let argc = c_int::from_ne_bytes(buffer[..4].try_into().expect("four bytes"));
        let rest = &buffer[4..];
        let arguments: Vec<String> = rest
            .split(|&byte| byte == 0)
            .skip(1)
            .filter(|part| !part.is_empty())
            .take(argc.max(0) as usize)
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        if !arguments.is_empty() {
            return arguments.join(" ");
        }
    }
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer holds the size passed.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if length > 0 {
        String::from_utf8_lossy(&path[..length as usize]).into_owned()
    } else {
        String::new()
    }
}

/// Processes of the current user, other than this one, whose working folder or an open
/// file is inside `dir`, sorted by pid. Other users' processes cannot be inspected
/// without root, as on Linux; a process of this user that cannot be inspected makes
/// the check partial. The short BSD info is readable for every process, so the owner
/// is always known.
pub fn processes_inside(dir: &Path) -> (Vec<Process>, Support) {
    let Some(pids) = all_pids() else {
        return (
            Vec::new(),
            Support::Unsupported("the process list could not be read"),
        );
    };
    let canonical = std::fs::canonicalize(dir).ok();
    let inside = |path: &Path| {
        path.starts_with(dir)
            || canonical
                .as_deref()
                .is_some_and(|dir| path.starts_with(dir))
    };
    let own = std::process::id() as c_int;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let mut found = Vec::new();
    let mut skipped = false;
    for pid in pids.into_iter().filter(|&pid| pid > 0 && pid != own) {
        // SAFETY: the struct is plain data.
        let mut bsd: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        if !pid_info(pid, libc::PROC_PIDT_SHORTBSDINFO, &mut bsd) {
            if last_errno() != Some(libc::ESRCH) {
                skipped = true;
            }
            continue;
        }
        if bsd.pbsi_uid != uid {
            continue;
        }
        // SAFETY: the struct is plain data.
        let mut vnodes: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let cwd = if pid_info(pid, libc::PROC_PIDVNODEPATHINFO, &mut vnodes) {
            Some(vnode_path(&vnodes.pvi_cdir))
        } else {
            if last_errno() != Some(libc::ESRCH) {
                skipped = true;
            }
            None
        };
        let hit = match &cwd {
            Some(cwd) if inside(cwd) => Some(cwd.clone()),
            _ => match open_vnode_paths(pid) {
                Ok(paths) => paths.into_iter().find(|path| inside(path)),
                Err(errno) => {
                    if errno != Some(libc::ESRCH) {
                        skipped = true;
                    }
                    None
                }
            },
        };
        if let Some(cwd) = hit {
            found.push(Process {
                pid: pid as u32,
                command: command_of(pid),
                cwd,
            });
        }
    }
    found.sort_by_key(|process| process.pid);
    let support = if skipped {
        Support::Partial(
            "macOS hid some of this user's processes; give the app Full Disk Access in \
             System Settings > Privacy & Security, then plan again",
        )
    } else {
        Support::Full
    };
    (found, support)
}

/// Paths under devfs, which are never read as data.
pub fn is_pseudo_path(path: &Path) -> bool {
    path.starts_with("/dev")
}

/// Checks an opened descriptor: refuses devfs and reports the path the descriptor
/// really refers to, so a path swapped after the check is caught.
pub fn check_descriptor(file: &File) -> std::io::Result<OpenedFile> {
    use std::os::fd::AsRawFd;
    let descriptor = file.as_raw_fd();
    // SAFETY: statfs is plain data, and fstatfs fills it for an open descriptor.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(descriptor, &mut stat) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: f_fstypename is a NUL-terminated name filled in by fstatfs.
    let kind = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) };
    if kind.to_bytes() == b"devfs" {
        return Ok(OpenedFile::Refused);
    }
    let mut path = [0u8; MAXPATHLEN];
    // SAFETY: F_GETPATH writes at most MAXPATHLEN bytes into the buffer.
    if unsafe { libc::fcntl(descriptor, libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
        return Ok(OpenedFile::Refused);
    }
    let end = path
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(MAXPATHLEN);
    Ok(OpenedFile::Path(super::path_from_bytes(&path[..end])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_xattr(path: &Path, name: &str, value: &[u8]) -> bool {
        let path = c_path(path).unwrap();
        let name = CString::new(name).unwrap();
        // SAFETY: both strings are NUL-terminated and the value length is passed.
        unsafe {
            libc::setxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                libc::XATTR_NOFOLLOW,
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
        assert!(set_xattr(&from, "user.kept", b"1"));
        assert!(set_xattr(&to, "user.inherited", b"2"));
        sync_xattrs(&from, &to).unwrap();
        let names: Vec<String> = xattr_names(&to)
            .unwrap()
            .into_iter()
            .map(|name| name.into_string().unwrap())
            .collect();
        assert_eq!(names, ["user.kept"]);
    }

    #[test]
    fn rename_refuses_to_replace() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        let to = dir.path().join("to");
        std::fs::write(&from, "a").unwrap();
        std::fs::write(&to, "b").unwrap();
        let error = rename_noreplace(&from, &to).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EEXIST));
        std::fs::remove_file(&to).unwrap();
        rename_noreplace(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "a");
    }

    #[test]
    fn umask_matches_the_mode_of_a_new_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new");
        std::fs::write(&path, "").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o666 & !umask());
    }

    #[test]
    fn a_child_working_inside_a_folder_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(dir.path())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (found, support) = processes_inside(dir.path());
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(support, Support::Full);
        let process = found
            .iter()
            .find(|process| process.pid == child.id())
            .expect("the child is listed");
        assert!(process.command.contains("sleep"), "{}", process.command);
    }

    #[test]
    fn an_open_file_inside_a_folder_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("held");
        std::fs::write(&inside, "").unwrap();
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("exec 3<\"$1\"; exec sleep 30")
            .arg("sh")
            .arg(&inside)
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (found, _) = processes_inside(dir.path());
        let _ = child.kill();
        let _ = child.wait();
        assert!(found.iter().any(|process| process.pid == child.id()));
    }

    #[test]
    fn descriptors_report_their_real_path_and_devfs_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, "").unwrap();
        let file = File::open(&path).unwrap();
        assert_eq!(
            check_descriptor(&file).unwrap(),
            OpenedFile::Path(std::fs::canonicalize(&path).unwrap())
        );
        let null = File::open("/dev/null").unwrap();
        assert_eq!(check_descriptor(&null).unwrap(), OpenedFile::Refused);
    }
}
