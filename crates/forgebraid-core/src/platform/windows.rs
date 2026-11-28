//! Windows: MoveFileExW and ReplaceFileW, volume serial and file index as identity,
//! lock files held without sharing, job objects, and paths as UTF-16.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_DELETE_PENDING,
    ERROR_SHARING_VIOLATION, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_ID_INFO, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileAttributeTagInfo,
    FileDispositionInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_ALWAYS, ReplaceFileW,
    SetFileInformationByHandle, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, DETACHED_PROCESS, OpenThread,
    ResumeThread, THREAD_SUSPEND_RESUME,
};

use super::{FileIdentity, OpenedFile};

/// There is no procfs on Windows: the hub's process table reads the system's process
/// list when it is given this path, and a procfs-like tree at any other path (tests use
/// that).
pub const PROC_ROOT: &str = "/proc";

const LOCK_FILE: &str = ".forgebraid.lock";
const LOCK_RETRY: Duration = Duration::from_millis(15);

/// Paths this long fail in the Win32 calls made here unless they are verbatim (`\\?\`);
/// the standard library uses the same limit, the one for creating a folder.
const LEGACY_MAX_PATH: usize = 248;

/// `path` as a NUL-terminated string for a Win32 call, in its verbatim form when it is
/// too long for the plain one.
pub(super) fn wide(path: &Path) -> Vec<u16> {
    let units = path.as_os_str().encode_wide().count();
    let path = if units >= LEGACY_MAX_PATH {
        verbatim(path)
    } else {
        path.to_owned()
    };
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// The verbatim form of `path`, made absolute and normalized first, since a verbatim
/// path is passed to the file system as it is.
pub(super) fn verbatim(path: &Path) -> PathBuf {
    let Ok(absolute) = std::path::absolute(path) else {
        return path.to_owned();
    };
    let mut plain = absolute.as_os_str().encode_wide();
    let mut form = OsString::new();
    match absolute.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) => form.push(r"\\?\"),
            Prefix::UNC(..) => {
                form.push(r"\\?\UNC");
                plain.next();
            }
            _ => return absolute,
        },
        _ => return absolute,
    }
    use std::os::windows::ffi::OsStringExt;
    form.push(OsString::from_wide(&plain.collect::<Vec<_>>()));
    PathBuf::from(form)
}

pub fn os_str_bytes(text: &OsStr) -> &[u8] {
    text.as_encoded_bytes()
}

/// Bytes from git and from file URIs are UTF-8 on Windows; anything else is replaced.
pub fn os_string_from_vec(bytes: Vec<u8>) -> OsString {
    match String::from_utf8(bytes) {
        Ok(text) => OsString::from(text),
        Err(error) => OsString::from(String::from_utf8_lossy(error.as_bytes()).into_owned()),
    }
}

pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// The real path of `path`, links resolved, without the `\\?\` prefix that
/// `std::fs::canonicalize` adds whenever the plain form names the same file: other
/// programs (git among them) and paths written in files use the plain form. Long
/// paths are simplified too; the standard library adds the prefix back when it opens
/// them.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    Ok(simplify_verbatim(std::fs::canonicalize(path)?))
}

pub(super) fn simplify_verbatim(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        let drive = rest.as_bytes();
        if drive.len() < 3
            || !drive[0].is_ascii_alphabetic()
            || drive[1] != b':'
            || drive[2] != b'\\'
        {
            return path;
        }
        rest.to_owned()
    } else {
        return path;
    };
    let fits = plain
        .trim_end_matches('\\')
        .split('\\')
        .skip(if plain.starts_with(r"\\") { 4 } else { 1 })
        .all(|name| {
            !name.is_empty()
                && !name.ends_with(['.', ' '])
                && !name.contains(['<', '>', ':', '"', '/', '|', '?', '*'])
                && !name.chars().any(char::is_control)
                && !is_device_name(OsStr::new(name))
        });
    if fits { PathBuf::from(plain) } else { path }
}

/// A command whose console programs do not flash a window of their own.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Starts the command detached from this console, in its own process group.
pub fn detach(command: &mut Command) {
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

fn handle_information(file: &File) -> std::io::Result<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: the structure is plain data and the handle is open for the whole call.
    unsafe {
        let mut information: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut information) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(information)
    }
}

/// Opens `path` itself, folder or reparse point included, only to read its attributes.
pub(super) fn open_for_attributes(path: &Path, follow: bool) -> std::io::Result<File> {
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
    if !follow {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(flags)
        .open(path)
}

/// The 64-bit volume serial number and the 128-bit file id, unique on ReFS too, unlike
/// the 64-bit file index. Plan files keep two numbers: an id that fits in 64 bits (every
/// NTFS id) is kept as it is, and a wider one is replaced by 64 bits of its SHA-256,
/// which unlike folding the halves together does not map related ids to one value.
///
/// FileIdInfo is answered by NTFS and ReFS on every supported Windows; the file index
/// is used only where it is not, such as FAT, whose index changes when a file is moved
/// to another folder, so a check there refuses a moved file rather than accept another.
pub(super) fn identity_of_handle(file: &File) -> Option<FileIdentity> {
    // SAFETY: FILE_ID_INFO is plain data and is passed with its own size.
    let information = unsafe {
        let mut information: FILE_ID_INFO = std::mem::zeroed();
        let ok = GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileIdInfo,
            (&mut information as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        );
        (ok != 0).then_some(information)
    };
    match information {
        Some(information) => Some((
            information.VolumeSerialNumber,
            fold_file_id(information.FileId.Identifier),
        )),
        None => handle_information(file).ok().map(|information| {
            (
                u64::from(information.dwVolumeSerialNumber),
                (u64::from(information.nFileIndexHigh) << 32)
                    | u64::from(information.nFileIndexLow),
            )
        }),
    }
}

fn fold_file_id(id: [u8; 16]) -> u64 {
    use sha2::{Digest, Sha256};
    let (low, high) = id.split_at(8);
    if high.iter().all(|&byte| byte == 0) {
        return u64::from_le_bytes(low.try_into().expect("eight bytes"));
    }
    let hash = Sha256::digest(id);
    u64::from_le_bytes(hash[..8].try_into().expect("eight bytes"))
}

/// The identity of `path` itself (volume serial number and file index); a symlink or
/// junction is not followed.
pub fn file_identity(path: &Path) -> Option<FileIdentity> {
    let file = open_for_attributes(path, false).ok()?;
    identity_of_handle(&file)
}

/// The identity of what `path` refers to, links followed.
pub fn identity_following(path: &Path) -> Option<FileIdentity> {
    let file = open_for_attributes(path, true).ok()?;
    identity_of_handle(&file)
}

fn volume_serial(path: &Path) -> Option<u32> {
    let file = open_for_attributes(path, true).ok()?;
    handle_information(&file)
        .ok()
        .map(|information| information.dwVolumeSerialNumber)
}

/// Whether `to`, or its nearest existing ancestor, is on the volume of `from`.
pub fn same_filesystem(from: &Path, to: &Path) -> bool {
    let mut existing = to;
    while !existing.exists() {
        match existing.parent() {
            Some(parent) => existing = parent,
            None => return false,
        }
    }
    match (volume_serial(from), volume_serial(existing)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

pub fn hard_links(path: &Path) -> std::io::Result<u64> {
    let file = open_for_attributes(path, true)?;
    Ok(u64::from(handle_information(&file)?.nNumberOfLinks))
}

/// Windows decides who may write a file by its DACL, which a replace keeps, so file
/// ownership is not checked.
pub fn owned_by_current_user(_metadata: &Metadata) -> bool {
    true
}

pub fn is_executable(metadata: &Metadata) -> bool {
    metadata.is_file()
}

pub fn is_char_device(_kind: &std::fs::FileType) -> bool {
    false
}

/// Windows has no Unix modes; this stands for the read-only attribute only.
pub fn file_mode(metadata: &Metadata) -> u32 {
    if metadata.permissions().readonly() {
        0o444
    } else {
        0o666
    }
}

pub fn umask() -> u32 {
    0o022
}

/// A replacement takes over the attributes, DACL and streams of the file it replaces,
/// so there is nothing to set beforehand.
pub fn set_file_mode(_file: &File, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// Folders and files under the user profile inherit its DACL, which is private.
pub fn set_path_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

pub fn match_group(_file: &File, _original: &Metadata) -> std::io::Result<()> {
    Ok(())
}

pub fn match_group_at(_path: &Path, _original: &Metadata) -> std::io::Result<()> {
    Ok(())
}

pub fn sync_xattrs(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Creating a symlink needs Developer Mode or the symlink privilege; without them this
/// fails with the system's error.
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    let base = link.parent().unwrap_or(Path::new("."));
    if base.join(target).is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

pub fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dir)
}

pub fn create_new_private(path: &Path) -> std::io::Result<File> {
    refuse_device_name(path)?;
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Names such as `CON`, `NUL` or `COM1.txt` open a device in any folder.
pub fn is_device_name(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches([' ', ':'])
        .to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            matches!(stem.get(..3), Some("COM" | "LPT"))
                && matches!(
                    stem.get(3..),
                    Some(
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                )
        }
    }
}

fn refuse_device_name(path: &Path) -> std::io::Result<()> {
    if is_pseudo_path(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the path names a device, not a file",
        ));
    }
    Ok(())
}

/// Opens a regular file for reading; device names and pipes are refused before the open.
pub fn open_regular(path: &Path) -> std::io::Result<File> {
    refuse_device_name(path)?;
    let file = OpenOptions::new().read(true).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// Opens `path` for reading without following a final symlink or junction.
pub fn open_nofollow(path: &Path) -> std::io::Result<File> {
    refuse_device_name(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    // Cloud placeholders (OneDrive) and deduplicated files are reparse points too; they
    // are opened again through their filter driver, which supplies the content.
    if reparse_tag(&file)?.is_some_and(|tag| !is_link_tag(tag)) {
        return reopen_same(&file, path);
    }
    Ok(file)
}

/// Opens `path` again, links followed, and refuses it unless it is still the file
/// `first` has open: the name may have been pointed elsewhere between the two opens.
fn reopen_same(first: &File, path: &Path) -> std::io::Result<File> {
    let again = OpenOptions::new().read(true).open(path)?;
    match (identity_of_handle(first), identity_of_handle(&again)) {
        (Some(before), Some(after)) if before == after => Ok(again),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the file changed while it was opened",
        )),
    }
}

pub(super) fn reparse_tag(file: &File) -> std::io::Result<Option<u32>> {
    // SAFETY: FILE_ATTRIBUTE_TAG_INFO is plain data and is passed with its own size.
    unsafe {
        let mut information: FILE_ATTRIBUTE_TAG_INFO = std::mem::zeroed();
        if GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileAttributeTagInfo,
            (&mut information as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(
            (information.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
                .then_some(information.ReparseTag),
        )
    }
}

/// Symlinks, junctions and other tags that name another file (IsReparseTagNameSurrogate).
fn is_link_tag(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

/// A file with other hard links would be split from them by a replace, and a
/// read-only one is not the user's to change.
pub fn check_replaceable(target: &Path) -> Result<(), String> {
    let metadata = std::fs::metadata(target).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("it is not a regular file".into());
    }
    if hard_links(target).map_err(|error| error.to_string())? > 1 {
        return Err("the file has other hard links, which a save would split from it".into());
    }
    if metadata.permissions().readonly() {
        return Err("the file is read-only".into());
    }
    Ok(())
}

/// Puts `temporary` in place of `target`. An existing target is replaced with
/// ReplaceFileW, which keeps its DACL, attributes and streams; a missing one is
/// created by a rename that fails if something appeared there meanwhile.
///
/// The replaced file is moved to a backup name rather than deleted, so a replacement
/// that fails halfway (ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 leaves the old file under the
/// backup name and the new content under its temporary name) can be put right by name.
pub fn replace_file(temporary: &Path, target: &Path) -> std::io::Result<()> {
    if target.symlink_metadata().is_err() {
        return rename_noreplace(temporary, target);
    }
    let backup = backup_name(target);
    let target_w = wide(target);
    let temporary_w = wide(temporary);
    let backup_w = wide(&backup);
    // SAFETY: the strings are NUL-terminated and live for the duration of the call.
    let replaced = unsafe {
        ReplaceFileW(
            target_w.as_ptr(),
            temporary_w.as_ptr(),
            backup_w.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if replaced != 0 {
        let _ = std::fs::remove_file(&backup);
        return Ok(());
    }
    recover_replacement(temporary, target, &backup, std::io::Error::last_os_error())
}

fn backup_name(target: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!(
        ".forgebraid.{}.{nanos}.{}.replaced",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    target.with_file_name(name)
}

/// Decides from what is left on disk after a failed ReplaceFileW, not from its error
/// code alone: the target is never left missing while a copy of it exists, and the new
/// content is never removed while it is the only copy.
fn recover_replacement(
    temporary: &Path,
    target: &Path,
    backup: &Path,
    error: std::io::Error,
) -> std::io::Result<()> {
    let exists = |path: &Path| path.symlink_metadata().is_ok();
    if exists(target) {
        if exists(backup) {
            return Err(kept(format!(
                "{} was not replaced ({error}); a copy of its earlier content is in {} and \
                 the new content is in {}",
                target.display(),
                backup.display(),
                temporary.display()
            )));
        }
        return Err(error);
    }
    if exists(backup) && rename_retrying(backup, target).is_ok() {
        return Err(kept(format!(
            "{} could not be replaced ({error}) and was put back as it was; the new content \
             is in {}",
            target.display(),
            temporary.display()
        )));
    }
    match rename_retrying(temporary, target) {
        Ok(()) => {
            let _ = std::fs::remove_file(backup);
            Ok(())
        }
        Err(rename_error) => {
            let mut message = format!(
                "{} is missing after a failed replace ({error}; {rename_error})",
                target.display()
            );
            if exists(temporary) {
                message += &format!("; the new content is in {}", temporary.display());
            }
            if exists(backup) {
                message += &format!("; the earlier content is in {}", backup.display());
            }
            Err(kept(message))
        }
    }
}

fn kept(message: String) -> std::io::Error {
    std::io::Error::other(ReplacementKept(message))
}

/// A scanner may hold a file that was just written for a moment.
fn rename_retrying(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match rename_noreplace(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if Instant::now() >= deadline || !from.exists() || to.exists() => {
                return Err(error);
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

#[derive(Debug)]
struct ReplacementKept(String);

impl std::fmt::Display for ReplacementKept {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ReplacementKept {}

/// Whether a failed [`replace_file`] kept the temporary file, which then must not be
/// removed: it holds the new content, and the message says where.
pub fn replacement_kept(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<ReplacementKept>())
}

/// Writes a finished temporary file over `target` with [`replace_file`].
pub fn persist_replacing(file: tempfile::NamedTempFile, target: &Path) -> std::io::Result<()> {
    let temporary = file.into_temp_path().keep().map_err(|error| error.error)?;
    replace_file(&temporary, target).inspect_err(|error| {
        if !replacement_kept(error) {
            let _ = std::fs::remove_file(&temporary);
        }
    })
}

/// Renames `from` to `to` on the same volume, failing instead of replacing anything
/// already at `to`.
pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    let from_w = wide(from);
    let to_w = wide(to);
    // SAFETY: both strings are NUL-terminated and live for the duration of the call.
    if unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    let in_use = error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32);
    if in_use
        && from
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err(std::io::Error::new(
            error.kind(),
            FolderInUse {
                folder: from.to_owned(),
                error,
            },
        ));
    }
    Err(error)
}

/// Windows refuses to rename a folder while any program has it, or anything inside it,
/// open.
#[derive(Debug)]
struct FolderInUse {
    folder: PathBuf,
    error: std::io::Error,
}

impl std::fmt::Display for FolderInUse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Windows refuses to move {} while a program has it or a file in it open \
             (an editor, a terminal, a file watcher or an antivirus scan); close it and \
             try again ({})",
            self.folder.display(),
            self.error
        )
    }
}

impl std::error::Error for FolderInUse {}

/// An exclusive lock on a folder: a lock file inside it, opened without sharing, so no
/// second handle (and so no second lock, delete or rename) can exist while it is held.
/// A lock file this lock created is deleted when the handle closes, a crash included; a
/// file that was already there under that name is held but kept.
pub struct DirLock {
    _file: File,
}

impl DirLock {
    /// Waits as long as it takes, like `flock` on the other systems.
    pub fn take(dir: &Path) -> std::io::Result<Self> {
        let mut denied_since = None;
        loop {
            match open_lock(dir)? {
                LockAttempt::Taken(file) => return Ok(Self { _file: file }),
                LockAttempt::Busy => denied_since = None,
                LockAttempt::Denied(error) => {
                    let since = *denied_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= DELETE_PENDING_WAIT {
                        return Err(error);
                    }
                }
            }
            std::thread::sleep(LOCK_RETRY);
        }
    }

    /// Retries a busy lock until `wait` has passed; `None` when it is still busy then.
    pub fn try_take(dir: &Path, wait: Duration) -> std::io::Result<Option<Self>> {
        let started = Instant::now();
        let mut denied_since = None;
        loop {
            match open_lock(dir)? {
                LockAttempt::Taken(file) => return Ok(Some(Self { _file: file })),
                LockAttempt::Busy => denied_since = None,
                LockAttempt::Denied(error) => {
                    let since = *denied_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= DELETE_PENDING_WAIT {
                        return Err(error);
                    }
                }
            }
            if started.elapsed() >= wait {
                return Ok(None);
            }
            std::thread::sleep(LOCK_RETRY);
        }
    }
}

/// How long opening the lock file may be denied before it counts as an error rather
/// than a lock file still being deleted.
const DELETE_PENDING_WAIT: Duration = Duration::from_secs(2);

enum LockAttempt {
    Taken(File),
    Busy,
    Denied(std::io::Error),
}

fn open_lock(dir: &Path) -> std::io::Result<LockAttempt> {
    if !std::fs::metadata(dir)?.is_dir() {
        return Err(std::io::Error::other("not a folder"));
    }
    let path = dir.join(LOCK_FILE);
    let path_w = wide(&path);
    // SAFETY: the path is NUL-terminated; the handle is checked and then owned by a File.
    let handle = unsafe {
        CreateFileW(
            path_w.as_ptr(),
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
            0,
            std::ptr::null(),
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_HIDDEN | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        return match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_SHARING_VIOLATION) => Ok(LockAttempt::Busy),
            // A lock file whose last handle just closed is still being deleted for a
            // moment, and opening it is denied until it is gone.
            Some(ERROR_ACCESS_DENIED | ERROR_DELETE_PENDING) => Ok(LockAttempt::Denied(error)),
            _ => Err(error),
        };
    }
    // SAFETY: GetLastError right after a successful OPEN_ALWAYS says whether it existed.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: the handle is valid and owned by nothing else.
    let file = unsafe { File::from_raw_handle(handle as _) };
    if existed {
        let metadata = file.metadata()?;
        if reparse_tag(&file)?.is_some() || !metadata.is_file() {
            return Err(std::io::Error::other(format!(
                "{} is not a lock file ForgeBraid can use; move it away",
                path.display()
            )));
        }
        // What a lock leaves behind when the system stopped before its file was deleted
        // is empty and hidden; anything else under that name is someone's file.
        let leftover =
            metadata.len() == 0 && metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0;
        if !leftover {
            return Ok(LockAttempt::Taken(file));
        }
    }
    // A file left behind if this fails is empty and hidden, so a later lock deletes it.
    let _ = delete_on_close(&file);
    Ok(LockAttempt::Taken(file))
}

fn delete_on_close(file: &File) -> std::io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the structure is plain data, passed with its own size; the handle has
    // DELETE access.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Starting a binary that is still open for writing somewhere.
pub fn is_text_file_busy(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
}

fn executable_extensions() -> Vec<String> {
    std::env::var("PATHEXT")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|extension| extension.starts_with('.') && extension.len() > 1)
        .map(str::to_owned)
        .collect()
}

/// The first file named `program`, or `program` with an extension from `PATHEXT`, in
/// the folders of `path` (a `PATH` value).
pub fn which_in(program: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let extensions = executable_extensions();
    let has_extension = Path::new(program).extension().is_some_and(|extension| {
        extensions
            .iter()
            .any(|known| known[1..].eq_ignore_ascii_case(&extension.to_string_lossy()))
    });
    let names: Vec<String> = if has_extension {
        vec![program.to_owned()]
    } else {
        extensions
            .iter()
            .map(|extension| format!("{program}{}", extension.to_ascii_lowercase()))
            .collect()
    };
    std::env::split_paths(path?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| {
            names
                .iter()
                .map(move |name| dir.join(name))
                .collect::<Vec<_>>()
        })
        .find(|candidate| std::fs::metadata(candidate).is_ok_and(|metadata| metadata.is_file()))
}

/// There is no tmux on Windows.
pub fn tmux_sockets() -> Vec<String> {
    Vec::new()
}

/// Starts a program detached from this console, in its own process group, with no
/// stdio, and reaps it from a thread.
pub fn spawn_detached(program: &OsString, args: &[OsString], dir: &Path) -> std::io::Result<u32> {
    let mut command = Command::new(program);
    detach(&mut command);
    let mut child = command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let id = child.id();
    std::thread::spawn(move || child.wait());
    Ok(id)
}

struct Job(HANDLE);

// SAFETY: a job object handle may be used and closed from any thread.
unsafe impl Send for Job {}

impl Job {
    fn new() -> std::io::Result<Self> {
        // SAFETY: no security attributes and no name; the handle is checked below.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Self(handle);
        // SAFETY: the structure is plain data, passed with its own size.
        unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(job)
    }

    fn assign(&self, child: &std::process::Child) -> std::io::Result<()> {
        // SAFETY: both handles are open; the child's handle lives as long as `child`.
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn terminate(&self) -> std::io::Result<()> {
        // SAFETY: the job handle is open until drop.
        if unsafe { TerminateJobObject(self.0, 1) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by CreateJobObjectW and is closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Resumes the threads of a process created suspended.
fn resume_process(pid: u32) -> std::io::Result<()> {
    // SAFETY: the snapshot handle is checked and closed; THREADENTRY32 is plain data
    // with its size set as the API requires; thread handles are closed after use.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0;
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !thread.is_null() {
                    if ResumeThread(thread) != u32::MAX {
                        resumed += 1;
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        if resumed == 0 {
            return Err(std::io::Error::other(
                "could not resume the started process",
            ));
        }
    }
    Ok(())
}

/// How long the output of a finished command may stay open: a pipe is held open only
/// by a process that kept a copy of it, and every such process was in the killed job.
const OUTPUT_CLOSE_WAIT: Duration = Duration::from_secs(5);

/// Runs `command` in a job object with no stdin and its output captured. The process
/// starts suspended and is put in the job before it runs, so everything it starts is
/// in the job too; the whole job is killed when it finishes or when `timeout` passes.
/// `None` means it timed out.
///
/// If this process dies between starting the command and putting it in the job, the
/// command stays suspended outside the job: it never runs, and it ends with its session.
pub fn run_killable(
    mut command: Command,
    timeout: Duration,
) -> std::io::Result<Option<std::process::Output>> {
    let job = Job::new()?;
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Err(error) = job.assign(&child).and_then(|()| resume_process(child.id())) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let out = read_in_background(child.stdout.take().expect("stdout is piped"));
    let err = read_in_background(child.stderr.take().expect("stderr is piped"));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            end_job(&job, &mut child)?;
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    end_job(&job, &mut child)?;
    let closed_by = Instant::now() + OUTPUT_CLOSE_WAIT;
    let collect = |output: std::sync::mpsc::Receiver<Vec<u8>>| {
        output
            .recv_timeout(closed_by.saturating_duration_since(Instant::now()))
            .map_err(|_| std::io::Error::other("the command's output stayed open after it ended"))
    };
    Ok(Some(std::process::Output {
        status,
        stdout: collect(out)?,
        stderr: collect(err)?,
    }))
}

/// Kills everything left in the job; if the job cannot be ended, at least the command.
fn end_job(job: &Job, child: &mut std::process::Child) -> std::io::Result<()> {
    job.terminate().map_err(|error| {
        let _ = child.kill();
        std::io::Error::new(
            error.kind(),
            format!("the processes started by the command could not be ended: {error}"),
        )
    })
}

fn read_in_background(
    mut pipe: impl std::io::Read + Send + 'static,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = pipe.read_to_end(&mut buffer);
        let _ = sender.send(buffer);
    });
    receiver
}

/// Device namespace paths (`\\.\`, `\\?\` other than a drive or a volume, pipe and
/// mailslot shares), a volume itself (`\\?\Volume{...}` with no file in it), DOS device
/// names and alternate data streams (`name:stream`), none of which is a plain file.
pub fn is_pseudo_path(path: &Path) -> bool {
    let mut volume = false;
    let mut named = false;
    let pseudo = path.components().any(|component| match component {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::DeviceNS(_) => true,
            Prefix::Verbatim(name) => {
                volume = name.to_string_lossy().starts_with("Volume{");
                !volume
            }
            Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) => {
                share.eq_ignore_ascii_case("pipe") || share.eq_ignore_ascii_case("mailslot")
            }
            _ => false,
        },
        Component::Normal(name) => {
            named = true;
            is_device_name(name) || name.encode_wide().any(|unit| unit == u16::from(b':'))
        }
        _ => false,
    });
    pseudo || (volume && !named)
}

/// Links followed while resolving a path before it counts as a loop.
const MAX_LINK_HOPS: usize = 40;

/// Whether `path`, and the target of every symlink and junction met on the way to it,
/// is free of the names [`is_pseudo_path`] refuses. Resolving a path with
/// `std::fs::canonicalize` opens it, and opening a pipe already reaches its server, so
/// this is checked from the names alone, opening only what is known to be no device.
pub fn resolves_to_files(path: &Path) -> bool {
    let Ok(mut rest) = std::path::absolute(path) else {
        return false;
    };
    let mut hops = 0;
    'resolve: loop {
        if is_pseudo_path(&rest) {
            return false;
        }
        let components: Vec<Component> = rest.components().collect();
        let mut current = PathBuf::new();
        for (index, component) in components.iter().enumerate() {
            current.push(component);
            if !matches!(component, Component::Normal(_)) {
                continue;
            }
            let Ok(metadata) = current.symlink_metadata() else {
                return true;
            };
            if !metadata.is_symlink() {
                continue;
            }
            hops += 1;
            let Ok(target) = std::fs::read_link(&current) else {
                return false;
            };
            if hops > MAX_LINK_HOPS {
                return false;
            }
            let mut next = current.parent().unwrap_or(&current).join(target);
            next.extend(&components[index + 1..]);
            match std::path::absolute(&next) {
                Ok(next) => rest = next,
                Err(_) => return false,
            }
            continue 'resolve;
        }
        return true;
    }
}

/// Refuses a reparse point or a device and reports the path the handle really refers
/// to, so a path swapped after the check is caught.
pub fn check_descriptor(file: &File) -> std::io::Result<OpenedFile> {
    if reparse_tag(file)?.is_some_and(is_link_tag) {
        return Ok(OpenedFile::Refused);
    }
    let handle = file.as_raw_handle() as HANDLE;
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: the buffer is writable for the length passed.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if length == 0 {
            return Ok(OpenedFile::Refused);
        }
        if length < buffer.len() {
            use std::os::windows::ffi::OsStringExt;
            let path = PathBuf::from(OsString::from_wide(&buffer[..length]));
            return Ok(if is_pseudo_path(&path) {
                OpenedFile::Refused
            } else {
                OpenedFile::Path(path)
            });
        }
        buffer.resize(length + 1, 0);
    }
}

/// Nothing to capture on Windows: new files take their permissions from the folder.
pub fn capture_umask() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_paths_are_simplified_only_when_the_plain_form_is_the_same_file() {
        let simple = |text: &str| simplify_verbatim(PathBuf::from(text));
        assert_eq!(
            simple(r"\\?\C:\Users\a b\x.md"),
            Path::new(r"C:\Users\a b\x.md")
        );
        assert_eq!(simple(r"\\?\C:\"), Path::new(r"C:\"));
        assert_eq!(
            simple(r"\\?\UNC\server\share\x"),
            Path::new(r"\\server\share\x")
        );
        for kept in [
            r"\\?\C:\dir\NUL",
            r"\\?\C:\dir\trailing.",
            r"\\?\C:\dir\space ",
            r"\\?\Volume{0000}\x",
        ] {
            assert_eq!(simple(kept), Path::new(kept));
        }
        let long = format!(r"C:\{}", "a".repeat(300));
        assert_eq!(simple(&format!(r"\\?\{long}")), Path::new(&long));
    }

    #[test]
    fn renaming_never_replaces_and_identity_follows_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let before = file_identity(&a).unwrap();
        let error = rename_noreplace(&a, &b).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b");
        let c = dir.path().join("c");
        rename_noreplace(&a, &c).unwrap();
        assert_eq!(file_identity(&c), Some(before));
        assert_ne!(file_identity(&b), Some(before));
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        rename_noreplace(&folder, &dir.path().join("moved")).unwrap();
        assert!(dir.path().join("moved").is_dir());
        assert!(same_filesystem(
            &c,
            &dir.path().join("missing").join("deeper")
        ));
        assert_eq!(hard_links(&c).unwrap(), 1);
        std::fs::hard_link(&c, dir.path().join("twin")).unwrap();
        assert_eq!(hard_links(&c).unwrap(), 2);
        assert!(check_replaceable(&c).is_err());
    }

    /// Whether a `ping` started by the job test runs, told apart by its address.
    fn job_test_ping_runs() -> bool {
        let (processes, _) = super::super::user_processes().unwrap();
        processes.iter().any(|process| {
            let mut args = process.cmdline.split(|&byte| byte == 0);
            args.next().is_some_and(|program| {
                String::from_utf8_lossy(program)
                    .to_lowercase()
                    .contains("ping")
            }) && args.any(|arg| arg == b"127.0.0.77")
        })
    }

    #[test]
    fn a_killed_job_takes_its_children_along() {
        let mut command = Command::new("cmd.exe");
        command.args(["/c", "ping -n 30 127.0.0.77 >nul"]);
        let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let watcher = {
            let running = running.clone();
            std::thread::spawn(move || {
                let mut seen = false;
                while running.load(std::sync::atomic::Ordering::Relaxed) && !seen {
                    seen = job_test_ping_runs();
                    std::thread::sleep(Duration::from_millis(100));
                }
                seen
            })
        };
        let started = Instant::now();
        let output = run_killable(command, Duration::from_secs(3)).unwrap();
        running.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(output.is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(watcher.join().unwrap(), "the descendant ran");
        let gone_by = Instant::now() + Duration::from_secs(5);
        while job_test_ping_runs() {
            assert!(Instant::now() < gone_by, "the descendant outlived its job");
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut command = Command::new("cmd.exe");
        command.args(["/c", "echo out& echo err 1>&2& exit /b 4"]);
        let output = run_killable(command, Duration::from_secs(20))
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(4));
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "out");
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "err");
    }

    #[test]
    fn a_failed_replace_is_put_right_from_what_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("notes.md");
        let temporary = dir.path().join(".forgebraid.new");
        let backup = backup_name(&target);
        let failure = || std::io::Error::from_raw_os_error(1177);

        std::fs::write(&temporary, "new").unwrap();
        std::fs::write(&backup, "old").unwrap();
        let error = recover_replacement(&temporary, &target, &backup, failure()).unwrap_err();
        assert!(replacement_kept(&error), "{error}");
        assert!(error.to_string().contains(".forgebraid.new"), "{error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&temporary).unwrap(), "new");

        std::fs::remove_file(&target).unwrap();
        recover_replacement(&temporary, &target, &backup, failure()).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert!(!temporary.exists() && !backup.exists());

        std::fs::write(&temporary, "newer").unwrap();
        let error = recover_replacement(&temporary, &target, &backup, failure()).unwrap_err();
        assert!(!replacement_kept(&error));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");

        std::fs::remove_file(&target).unwrap();
        std::fs::remove_file(&temporary).unwrap();
        let error = recover_replacement(&temporary, &target, &backup, failure()).unwrap_err();
        assert!(replacement_kept(&error));

        std::fs::write(&target, "kept").unwrap();
        std::fs::write(&temporary, "new").unwrap();
        replace_file(&temporary, &target).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_lock_keeps_a_file_it_did_not_create() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join(LOCK_FILE);
        std::fs::write(&lock, "someone's notes").unwrap();
        let held = DirLock::take(dir.path()).unwrap();
        assert!(
            DirLock::try_take(dir.path(), Duration::from_millis(50))
                .unwrap()
                .is_none()
        );
        drop(held);
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "someone's notes");
        std::fs::remove_file(&lock).unwrap();

        std::fs::write(&lock, "").unwrap();
        let wide = wide(&lock);
        // SAFETY: the string is NUL-terminated.
        assert_ne!(
            unsafe {
                windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(
                    wide.as_ptr(),
                    FILE_ATTRIBUTE_HIDDEN,
                )
            },
            0
        );
        drop(DirLock::take(dir.path()).unwrap());
        assert!(!lock.exists(), "a leftover lock file is cleaned up");

        let elsewhere = dir.path().join("elsewhere.txt");
        std::fs::write(&elsewhere, "x").unwrap();
        std::os::windows::fs::symlink_file(&elsewhere, &lock).unwrap();
        assert!(DirLock::take(dir.path()).is_err());
        assert!(lock.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "x");
    }

    #[test]
    fn long_paths_reach_the_win32_calls_in_verbatim_form() {
        assert_eq!(
            verbatim(Path::new(r"C:\a\..\b/c")),
            Path::new(r"\\?\C:\b\c")
        );
        assert_eq!(
            verbatim(Path::new(r"\\server\share\x")),
            Path::new(r"\\?\UNC\server\share\x")
        );
        assert_eq!(
            wide(Path::new(r"C:\x")),
            r"C:\x".encode_utf16().chain([0]).collect::<Vec<_>>()
        );
        let dir = tempfile::tempdir().unwrap();
        let mut deep = dir.path().to_owned();
        while deep.as_os_str().len() < 400 {
            deep.push("a-folder-name-of-some-length");
        }
        std::fs::create_dir_all(&deep).unwrap();
        let target = deep.join("notes.md");
        let temporary = deep.join(".forgebraid.new");
        std::fs::write(&temporary, "first").unwrap();
        replace_file(&temporary, &target).unwrap();
        std::fs::write(&temporary, "second").unwrap();
        replace_file(&temporary, &target).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "second");
        rename_noreplace(&target, &deep.join("moved.md")).unwrap();
        let _lock = DirLock::take(&deep).unwrap();
    }

    #[test]
    fn wide_file_ids_do_not_fold_onto_each_other() {
        let id = |low: u64, high: u64| {
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&low.to_le_bytes());
            bytes[8..].copy_from_slice(&high.to_le_bytes());
            bytes
        };
        assert_eq!(fold_file_id(id(42, 0)), 42);
        assert_ne!(fold_file_id(id(5, 3)), fold_file_id(id(3, 5)));
        assert_ne!(fold_file_id(id(5, 3)), fold_file_id(id(6, 0)));
    }

    #[test]
    fn a_file_swapped_between_two_opens_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AGENTS.md");
        std::fs::write(&path, "rules").unwrap();
        let first = File::open(&path).unwrap();
        assert!(reopen_same(&first, &path).is_ok());
        std::fs::rename(&path, dir.path().join("moved.md")).unwrap();
        std::fs::write(&path, "other").unwrap();
        assert!(reopen_same(&first, &path).is_err());
    }

    #[test]
    fn links_to_devices_are_refused_before_anything_opens_them() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.md");
        std::fs::write(&real, "x").unwrap();
        assert!(resolves_to_files(&real));
        assert!(resolves_to_files(&dir.path().join("missing.md")));
        let link = dir.path().join("link.md");
        std::os::windows::fs::symlink_file(&real, &link).unwrap();
        assert!(resolves_to_files(&link));
        let device = dir.path().join("device.md");
        std::os::windows::fs::symlink_file(r"\\localhost\pipe\forgebraid-test", &device).unwrap();
        assert!(!resolves_to_files(&device));
        let hop = dir.path().join("hop.md");
        std::os::windows::fs::symlink_file("device.md", &hop).unwrap();
        assert!(!resolves_to_files(&hop));
        let folder = dir.path().join("folder");
        std::os::windows::fs::symlink_dir(r"\\localhost\pipe", &folder).unwrap();
        assert!(!resolves_to_files(&folder.join("x.md")));
        let looping = dir.path().join("loop.md");
        std::os::windows::fs::symlink_file(&looping, &looping).unwrap();
        assert!(!resolves_to_files(&looping));
    }

    #[test]
    fn device_paths_are_pseudo_and_drives_are_not() {
        for device in [
            r"\\.\pipe\x",
            r"\\?\pipe\x",
            r"\\?\NUL",
            r"\\?\PhysicalDrive0",
            r"\\?\GLOBALROOT\Device\x",
            r"\\localhost\pipe\x",
            r"\\host\mailslot\x",
            r"C:\dir\COM0",
            r"C:\dir\lpt1.txt",
            r"C:\dir\notes.md:hidden",
            r"C:\dir\credentials.json:notes.md",
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}",
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\",
        ] {
            assert!(is_pseudo_path(Path::new(device)), "{device}");
        }
        for file in [
            r"C:\dir\x.md",
            r"\\?\C:\dir\x.md",
            r"\\?\UNC\server\share\x.md",
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\x.md",
            r"\\server\share\x.md",
        ] {
            assert!(!is_pseudo_path(Path::new(file)), "{file}");
        }
    }

    #[test]
    fn which_uses_pathext_and_skips_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool.cmd"), "").unwrap();
        std::fs::create_dir(dir.path().join("other.exe")).unwrap();
        let path = dir.path().as_os_str();
        assert_eq!(
            which_in("tool", Some(path)),
            Some(dir.path().join("tool.cmd"))
        );
        assert_eq!(
            which_in("tool.cmd", Some(path)),
            Some(dir.path().join("tool.cmd"))
        );
        assert_eq!(which_in("other", Some(path)), None);
        assert_eq!(which_in("missing", Some(path)), None);
    }

    #[test]
    fn the_read_guard_refuses_reparse_points() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.md");
        std::fs::write(&real, "x").unwrap();
        let link = dir.path().join("link.md");
        std::os::windows::fs::symlink_file(&real, &link).unwrap();
        let opened = open_nofollow(&link).unwrap();
        assert_eq!(check_descriptor(&opened).unwrap(), OpenedFile::Refused);
        let opened = open_nofollow(&real).unwrap();
        let OpenedFile::Path(path) = check_descriptor(&opened).unwrap() else {
            panic!("a plain file is reported by its path");
        };
        assert!(path.ends_with("real.md"));
    }
}
