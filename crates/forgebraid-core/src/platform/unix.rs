//! Unix pieces shared by Linux and macOS: modes, owners and groups, flock, process
//! groups, and paths as raw bytes.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::FileIdentity;

pub fn os_str_bytes(text: &OsStr) -> &[u8] {
    text.as_bytes()
}

pub fn os_string_from_vec(bytes: Vec<u8>) -> OsString {
    OsString::from_vec(bytes)
}

pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}

pub fn identity_of(metadata: &Metadata) -> FileIdentity {
    (metadata.dev(), metadata.ino())
}

pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// A command for a child process; on Windows the same call keeps console windows hidden.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

/// Starts the command in its own process group, so it outlives this process's
/// terminal session and a signal to this group does not reach it.
pub fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

/// The identity of what `path` refers to, symlinks followed.
pub fn identity_following(path: &Path) -> Option<FileIdentity> {
    std::fs::metadata(path)
        .ok()
        .map(|metadata| identity_of(&metadata))
}

/// The identity of `path` itself; a symlink is not followed.
pub fn file_identity(path: &Path) -> Option<FileIdentity> {
    path.symlink_metadata()
        .ok()
        .map(|metadata| identity_of(&metadata))
}

/// Whether `to`, or its nearest existing ancestor, is on the filesystem of `from`.
pub fn same_filesystem(from: &Path, to: &Path) -> bool {
    let mut existing = to;
    while !existing.exists() {
        match existing.parent() {
            Some(parent) => existing = parent,
            None => return false,
        }
    }
    match (std::fs::metadata(from), std::fs::metadata(existing)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

pub fn hard_links(path: &Path) -> std::io::Result<u64> {
    Ok(std::fs::metadata(path)?.nlink())
}

pub fn owned_by_current_user(metadata: &Metadata) -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    metadata.uid() == unsafe { libc::geteuid() }
}

pub fn is_executable(metadata: &Metadata) -> bool {
    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
}

pub fn is_char_device(kind: &std::fs::FileType) -> bool {
    kind.is_char_device()
}

pub fn is_socket(kind: &std::fs::FileType) -> bool {
    kind.is_socket()
}

/// Permission bits, setuid, setgid and sticky included.
pub fn file_mode(metadata: &Metadata) -> u32 {
    metadata.permissions().mode() & 0o7777
}

pub fn set_file_mode(file: &File, mode: u32) -> std::io::Result<()> {
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

pub fn set_path_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Gives `file` the group of `original` when they differ.
pub fn match_group(file: &File, original: &Metadata) -> std::io::Result<()> {
    if file.metadata()?.gid() != original.gid() {
        std::os::unix::fs::fchown(file, None, Some(original.gid()))?;
    }
    Ok(())
}

/// Like [`match_group`], for a file given by its path.
pub fn match_group_at(path: &Path, original: &Metadata) -> std::io::Result<()> {
    if std::fs::metadata(path)?.gid() != original.gid() {
        std::os::unix::fs::chown(path, None, Some(original.gid()))?;
    }
    Ok(())
}

pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Creates `dir` and its missing parents; the folders it creates get mode 0700.
pub fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Creates one new folder with mode 0700.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

/// Creates a new file for writing with mode 0600; fails if it exists.
pub fn create_new_private(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Opens a regular file for reading. The type is checked on the opened descriptor, and
/// the open does not block, so a pipe put in place of the file cannot hang the reader.
pub fn open_regular(path: &Path) -> std::io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// Opens `path` for reading without following a final symlink and without blocking.
pub fn open_nofollow(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Replacing the file by rename gives it a new owner and drops its ACL, so a file the
/// user could not write in place, or one owned by someone else, is left alone.
pub fn check_replaceable(target: &Path) -> Result<(), String> {
    let metadata = std::fs::metadata(target).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("it is not a regular file".into());
    }
    if !owned_by_current_user(&metadata) {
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

/// Resolving a path on Unix reads only directories and links, never opening what it
/// names, so there is nothing to refuse before it.
pub fn resolves_to_files(_path: &Path) -> bool {
    true
}

/// Puts `temporary` in place of `target`, replacing it if it exists.
pub fn replace_file(temporary: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::rename(temporary, target)
}

/// A rename either happens or leaves the target as it was.
pub fn replacement_kept(_error: &std::io::Error) -> bool {
    false
}

/// Writes a finished temporary file over `target` with [`replace_file`].
pub fn persist_replacing(file: tempfile::NamedTempFile, target: &Path) -> std::io::Result<()> {
    file.persist(target).map(drop).map_err(|error| error.error)
}

/// An exclusive lock on a folder itself, held until dropped. Deleting a file cannot
/// release it, unlike a lock file.
pub struct DirLock {
    _file: File,
}

impl DirLock {
    /// Waits as long as it takes.
    pub fn take(dir: &Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let file = File::open(dir)?;
        // SAFETY: the descriptor is open for the lifetime of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            Ok(Self { _file: file })
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    /// Retries a busy lock until `wait` has passed; `None` when it is still busy then.
    pub fn try_take(dir: &Path, wait: Duration) -> std::io::Result<Option<Self>> {
        use std::os::fd::AsRawFd;
        // A child forked by another thread holds a copy of the descriptor until it
        // execs, and with it the lock, so a busy lock is retried briefly before it
        // counts as held by someone else.
        let deadline = std::time::Instant::now() + wait;
        let file = File::open(dir)?;
        loop {
            // SAFETY: flock on a file descriptor owned by `file` for its whole lifetime.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(Some(Self { _file: file }));
            }
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EWOULDBLOCK) {
                return Err(error);
            }
            if std::time::Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

/// `exec` of a binary that is still open for writing somewhere.
pub fn is_text_file_busy(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(libc::ETXTBSY)
}

/// The first executable file named `program` in the folders of `path` (a `PATH` value).
pub fn which_in(program: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .map(|dir| dir.join(program))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|metadata| is_executable(&metadata))
        })
}

/// Sockets in tmux's socket folder (`$TMUX_TMPDIR` or `/tmp`, then `tmux-<uid>`).
pub fn tmux_sockets() -> Vec<String> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let base = std::env::var_os("TMUX_TMPDIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    sockets_in(&base.join(format!("tmux-{uid}")))
}

pub fn sockets_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| is_socket(&kind)))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// Starts a program in its own process group with no stdio and reaps it from a
/// thread, so a long-running app does not collect zombies.
pub fn spawn_detached(program: &OsString, args: &[OsString], dir: &Path) -> std::io::Result<u32> {
    use std::os::unix::process::CommandExt;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let id = child.id();
    std::thread::spawn(move || child.wait());
    Ok(id)
}

/// Runs `command` in its own process group with no stdin and its output captured.
/// The whole group is killed when it finishes or when `timeout` passes; `None` means
/// it timed out.
pub fn run_killable(
    command: Command,
    timeout: Duration,
) -> std::io::Result<Option<std::process::Output>> {
    run_killable_limited(command, timeout, u64::MAX)
}

pub(crate) fn run_killable_limited(
    mut command: Command,
    timeout: Duration,
    limit: u64,
) -> std::io::Result<Option<std::process::Output>> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let group = child.id() as i32;
    let kill_group = || {
        // SAFETY: kill with a negative pid signals the process group created above.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    };
    fn capture(mut stream: impl Read, limit: u64) -> Vec<u8> {
        let mut buffer = Vec::new();
        let _ = stream.by_ref().take(limit).read_to_end(&mut buffer);
        // Closing the pipe at the cap would interrupt a still-running writer.
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
        buffer
    }
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let out = std::thread::spawn(move || capture(stdout, limit));
    let err = std::thread::spawn(move || capture(stderr, limit));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            kill_group();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    kill_group();
    Ok(Some(std::process::Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    }))
}
