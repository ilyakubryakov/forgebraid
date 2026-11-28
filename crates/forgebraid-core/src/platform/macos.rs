//! macOS only: renamex_np, the xattr calls with XATTR_NOFOLLOW, libproc and F_GETPATH.

use std::ffi::{CStr, CString, c_int, c_void};
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::{OpenedFile, Process, Support};

/// There is no procfs on macOS: the hub's process table reads libproc when it is given
/// this path, and a procfs-like tree at any other path (tests use that).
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

static UMASK: OnceLock<u32> = OnceLock::new();

/// Reads the umask, which macOS only reveals by setting it. The change is process-wide,
/// so the CLI and the app call this first thing in `main`, before any other thread or
/// child exists.
pub fn capture_umask() {
    UMASK.get_or_init(|| {
        // SAFETY: umask has no preconditions; the old value is restored right away.
        unsafe {
            let old = libc::umask(0o022);
            libc::umask(old);
            u32::from(old)
        }
    });
}

/// The umask captured at start, or the common 022 when `capture_umask` was not called
/// (tests, other embedders); it is never probed later, when threads may be running.
pub fn umask() -> u32 {
    UMASK.get().copied().unwrap_or(0o022)
}

fn c_path(path: &Path) -> std::io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
}

/// Copies every extended attribute. Every attribute is tried; the first failure is
/// returned at the end.
pub fn try_copy_xattrs(from: &Path, to: &Path) -> std::io::Result<()> {
    let from_c = c_path(from)?;
    let to_c = c_path(to)?;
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
            libc::setxattr(
                to_c.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                libc::XATTR_NOFOLLOW,
            )
        };
        if set != 0 {
            first_error.get_or_insert_with(std::io::Error::last_os_error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// The value of one attribute. A value that grows between sizing and reading (ERANGE)
/// is read again; the buffer is never empty and the length is checked before use.
fn read_xattr(path: &CString, name: &CString) -> std::io::Result<Vec<u8>> {
    for _ in 0..4 {
        // SAFETY: a null buffer asks only for the size.
        let size = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
                libc::XATTR_NOFOLLOW,
            )
        };
        if size < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut value = vec![0u8; size as usize + 64];
        // SAFETY: the buffer holds `value.len()` bytes.
        let read = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                libc::XATTR_NOFOLLOW,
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
    sync_acl(from, to)?;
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

const ACL_TYPE_EXTENDED: c_int = 0x0000_0100;

unsafe extern "C" {
    fn acl_get_link_np(path: *const libc::c_char, kind: c_int) -> *mut c_void;
    fn acl_set_link_np(path: *const libc::c_char, kind: c_int, acl: *mut c_void) -> c_int;
    fn acl_init(count: c_int) -> *mut c_void;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// Gives `to` the extended ACL of `from`, or none when `from` has none: macOS keeps
/// ACLs apart from extended attributes, and a new file may have inherited one from its
/// folder that the original did not have.
fn sync_acl(from: &Path, to: &Path) -> std::io::Result<()> {
    let from_c = c_path(from)?;
    let to_c = c_path(to)?;
    // SAFETY: the path is NUL-terminated; a non-null result is freed below.
    let mut acl = unsafe { acl_get_link_np(from_c.as_ptr(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ENOENT) {
            return Err(error);
        }
        // SAFETY: acl_init has no preconditions; the result is freed below.
        acl = unsafe { acl_init(0) };
        if acl.is_null() {
            return Err(std::io::Error::last_os_error());
        }
    }
    // SAFETY: the path is NUL-terminated and `acl` is a valid ACL from above.
    let set = unsafe { acl_set_link_np(to_c.as_ptr(), ACL_TYPE_EXTENDED, acl) };
    let result = if set == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    };
    // SAFETY: `acl` came from acl_get_link_np or acl_init and is freed once.
    unsafe { acl_free(acl) };
    result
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

/// Every pid, or `None` when the list cannot be read completely: a buffer the kernel
/// filled to the brim may have been too small, so it is read again with more room.
fn all_pids() -> Option<Vec<c_int>> {
    let mut room = 64;
    for _ in 0..4 {
        // SAFETY: a null buffer asks only for the number of processes.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return None;
        }
        let mut pids = vec![0 as c_int; count as usize + room];
        let bytes = (pids.len() * std::mem::size_of::<c_int>()) as c_int;
        // SAFETY: the buffer holds `bytes` bytes.
        let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if filled <= 0 {
            return None;
        }
        if (filled as usize) < pids.len() {
            pids.truncate(filled as usize);
            return Some(pids);
        }
        room *= 4;
    }
    None
}

/// How much of a process's open files could be read.
enum Coverage {
    Complete,
    /// The process ended while it was being read.
    Gone,
    Incomplete,
}

/// The paths of the files `pid` has open that could be read, and whether that is all
/// of them. Paths found are kept even when a later descriptor cannot be read, so a
/// confirmed hit is never lost to a partial failure.
fn open_vnode_paths(pid: c_int) -> (Vec<PathBuf>, Coverage) {
    let gone_or_incomplete = |errno: Option<i32>| {
        if errno == Some(libc::ESRCH) {
            Coverage::Gone
        } else {
            Coverage::Incomplete
        }
    };
    let mut fds: Vec<libc::proc_fdinfo> = Vec::new();
    let mut complete = false;
    let mut slack = 32;
    for _ in 0..3 {
        clear_errno();
        // SAFETY: a null buffer asks only for the size the descriptor list needs.
        let needed =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed < 0 || (needed == 0 && failed()) {
            return (Vec::new(), gone_or_incomplete(last_errno()));
        }
        let capacity = needed as usize / std::mem::size_of::<libc::proc_fdinfo>() + slack;
        fds = Vec::with_capacity(capacity);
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
            return (Vec::new(), gone_or_incomplete(last_errno()));
        }
        // SAFETY: the kernel wrote `filled` bytes of whole proc_fdinfo entries.
        unsafe { fds.set_len(filled as usize / std::mem::size_of::<libc::proc_fdinfo>()) };
        if filled < bytes {
            complete = true;
            break;
        }
        slack *= 8;
    }
    let mut paths = Vec::new();
    for fd in fds
        .iter()
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
    {
        // SAFETY: the struct is plain data and its size is passed.
        let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<VnodeFdInfoWithPath>() as c_int;
        clear_errno();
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
            let path = vnode_path(&info.pvip);
            if path.as_os_str().is_empty() {
                complete = false;
            } else {
                paths.push(path);
            }
        } else {
            match last_errno() {
                Some(libc::EBADF) => {}
                Some(libc::ESRCH) => return (paths, Coverage::Gone),
                _ => complete = false,
            }
        }
    }
    let coverage = if complete {
        Coverage::Complete
    } else {
        Coverage::Incomplete
    };
    (paths, coverage)
}

/// The short name of `pid` (no arguments, which can carry secrets that would end up
/// in a saved plan), or the file name of its executable.
fn command_of(pid: c_int) -> String {
    let mut name = [0u8; 256];
    // SAFETY: the buffer holds the size passed.
    let length = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    if length > 0 {
        return String::from_utf8_lossy(&name[..length as usize]).into_owned();
    }
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer holds the size passed.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if length > 0 {
        let path = Path::new(std::ffi::OsStr::from_bytes(&path[..length as usize]));
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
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
            _ => {
                let (paths, coverage) = open_vnode_paths(pid);
                if matches!(coverage, Coverage::Incomplete) {
                    skipped = true;
                }
                paths.into_iter().find(|path| inside(path))
            }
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
            "macOS hides some of this user's processes from apps without Full Disk \
             Access (System Settings > Privacy & Security)",
        )
    } else {
        Support::Full
    };
    (found, support)
}

/// Arguments kept from a command line: enough to recognise an agent and its session,
/// never the whole line, which can carry secrets.
pub const ARGS_KEPT: usize = 32;

/// One of this user's processes as the hub's process table needs it.
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: u32,
    /// The first [`ARGS_KEPT`] arguments, separated by NUL bytes, as in procfs.
    pub cmdline: Vec<u8>,
}

/// This user's processes with their arguments; `None` when the process list cannot be
/// read, and `skipped` when some of this user's processes could not be read.
pub fn user_processes() -> Option<(Vec<ProcessInfo>, bool)> {
    let pids = all_pids()?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let own = std::process::id() as c_int;
    let mut found = Vec::new();
    let mut skipped = false;
    for pid in pids.into_iter().filter(|&pid| pid > 0 && pid != own) {
        // SAFETY: the struct is plain data.
        let mut bsd: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        if !pid_info(pid, libc::PROC_PIDT_SHORTBSDINFO, &mut bsd) {
            skipped |= last_errno() != Some(libc::ESRCH);
            continue;
        }
        if bsd.pbsi_uid != uid || bsd.pbsi_status == libc::SZOMB {
            continue;
        }
        match arguments(pid) {
            Ok(cmdline) => found.push(ProcessInfo {
                pid: pid as u32,
                ppid: bsd.pbsi_ppid,
                cmdline,
            }),
            Err(gone) => skipped |= !gone,
        }
    }
    Some((found, skipped))
}

/// The first [`ARGS_KEPT`] arguments of `pid` from `KERN_PROCARGS2`, NUL-separated.
/// The environment that follows them in the same buffer is never looked at. `Err(true)`
/// when the process is gone.
fn arguments(pid: c_int) -> Result<Vec<u8>, bool> {
    let mut max: c_int = 0;
    let mut size = std::mem::size_of::<c_int>();
    let mut name = [libc::CTL_KERN, libc::KERN_ARGMAX];
    // SAFETY: the name has two levels and the output is one c_int of the size passed.
    let ok = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            2,
            (&raw mut max).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } == 0;
    if !ok || max <= 0 {
        return Err(false);
    }
    let mut buffer = vec![0u8; max as usize];
    let mut size = buffer.len();
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // SAFETY: the buffer holds `size` bytes.
    let ok = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } == 0;
    if !ok {
        let errno = last_errno();
        // A process that ended, or a zombie, answers EINVAL or ESRCH.
        return Err(matches!(errno, Some(libc::ESRCH) | Some(libc::EINVAL)));
    }
    Ok(parse_procargs(&buffer[..size.min(buffer.len())], ARGS_KEPT))
}

/// Reads `argc`, skips the executable path, and keeps the first `limit` arguments.
/// The arguments start at the next 8-byte boundary after the path's NUL (counted from
/// the end of `argc`), so an empty argument is never mistaken for padding; reading
/// stops at `argc` or at the first empty argument, so the environment strings that
/// follow are never read.
pub fn parse_procargs(buffer: &[u8], limit: usize) -> Vec<u8> {
    let Some(count) = buffer
        .get(..4)
        .and_then(|bytes| bytes.try_into().ok())
        .map(i32::from_ne_bytes)
    else {
        return Vec::new();
    };
    let rest = &buffer[4..];
    let Some(after_path) = rest.iter().position(|&byte| byte == 0) else {
        return Vec::new();
    };
    let start = (after_path + 1).next_multiple_of(8);
    let Some(padding) = rest.get(after_path..start) else {
        return Vec::new();
    };
    if padding.iter().any(|&byte| byte != 0) {
        return Vec::new();
    }
    let mut cmdline = Vec::new();
    for arg in rest[start..]
        .split(|&byte| byte == 0)
        .take((count.max(0) as usize).min(limit))
        .take_while(|arg| !arg.is_empty())
    {
        cmdline.extend_from_slice(arg);
        cmdline.push(0);
    }
    cmdline
}

/// The parent and the start time, in microseconds since the epoch, of a running process.
pub fn process_stat(pid: u32) -> Option<(u32, u64)> {
    // SAFETY: the struct is plain data.
    let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    if !pid_info(pid as c_int, libc::PROC_PIDTBSDINFO, &mut bsd) || bsd.pbi_status == libc::SZOMB {
        return None;
    }
    Some((
        bsd.pbi_ppid,
        bsd.pbi_start_tvsec * 1_000_000 + bsd.pbi_start_tvusec,
    ))
}

pub fn process_cmdline(pid: u32) -> Option<Vec<u8>> {
    arguments(pid as c_int).ok()
}

pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    // SAFETY: the struct is plain data.
    let mut vnodes: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    pid_info(pid as c_int, libc::PROC_PIDVNODEPATHINFO, &mut vnodes)
        .then(|| vnode_path(&vnodes.pvi_cdir))
        .filter(|path| !path.as_os_str().is_empty())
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
        capture_umask();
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
        // Full or Partial depends on the machine (Full Disk Access, protected system
        // processes); either way the child must be found.
        assert!(!matches!(support, Support::Unsupported(_)), "{support:?}");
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
    fn procargs_keep_only_the_arguments() {
        let procargs = |argc: i32, strings: &[u8]| {
            let mut buffer = argc.to_ne_bytes().to_vec();
            buffer.extend_from_slice(strings);
            buffer
        };
        let buffer = procargs(
            3,
            b"/usr/local/bin/claude\0\0\0claude\0--resume\0abc\0HOME=/x\0SECRET=y\0",
        );
        assert_eq!(parse_procargs(&buffer, 32), b"claude\0--resume\0abc\0");
        assert_eq!(parse_procargs(&buffer, 1), b"claude\0");
        let empty_first = procargs(2, b"/bin/sleep\0\0\0\0\0\0\x005\0SECRET=y\0");
        assert!(parse_procargs(&empty_first, 32).is_empty());
        let lying = procargs(5, b"/bin/sleep\0\0\0\0\0\0sleep\x005\0\0SECRET=y\0");
        assert_eq!(parse_procargs(&lying, 32), b"sleep\x005\0");
        let path_of_seven = procargs(1, b"/bin/ab\0x\0SECRET=y\0");
        assert_eq!(parse_procargs(&path_of_seven, 32), b"x\0");
        assert!(parse_procargs(&procargs(1, b"/bin/sleep\0\0\0x\0"), 32).is_empty());
        assert!(parse_procargs(&[1, 0], 32).is_empty());
    }

    #[test]
    fn the_hub_table_reads_start_times_arguments_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(dir.path())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let pid = child.id();
        let (ppid, started) = process_stat(pid).unwrap();
        assert_eq!(ppid, std::process::id());
        assert_eq!(process_stat(pid).unwrap().1, started);
        assert_eq!(process_cmdline(pid).unwrap(), b"sleep\x0030\0");
        assert_eq!(
            process_cwd(pid).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
        let (listed, _) = user_processes().unwrap();
        assert!(
            listed
                .iter()
                .any(|process| process.pid == pid && process.ppid == ppid)
        );
        let _ = child.kill();
        let _ = child.wait();
        assert!(process_stat(pid).is_none());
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
