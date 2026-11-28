//! Windows: the process list (Toolhelp), owners (WTS and tokens), start times, command
//! lines and working folders (the PEB), and the processes holding files open (asked of
//! the file system file by file).

use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_FULL_DIR_INFORMATION, FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, FileFullDirectoryInformation, FileProcessIdsUsingFileInformation,
    NtCreateFile, NtQueryDirectoryFile, NtQueryInformationFile,
};
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
    ProcessWow64Information,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    NTSTATUS, OBJ_CASE_INSENSITIVE, STATUS_BUFFER_OVERFLOW, STATUS_DELETE_PENDING,
    STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_INFO_CLASS,
    STATUS_INVALID_PARAMETER, STATUS_NO_MORE_FILES, STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND, UNICODE_STRING, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetLengthSid, GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetLongPathNameW, SYNCHRONIZE,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_PROCESS_INFO_EXW, WTSEnumerateProcessesExW, WTSFreeMemoryExW,
    WTSTypeProcessInfoLevel1,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
    QueryFullProcessImageNameW, WaitForSingleObject,
};

use super::{FileIdentity, Process, Support};

const WTS_ANY_SESSION: u32 = 0xFFFF_FFFE;
/// Arguments kept from a command line: enough to recognise an agent and its session,
/// never the whole line, which can carry secrets.
pub const ARGS_KEPT: usize = 32;

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this module and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

// SAFETY: a process handle may be used from any thread.
unsafe impl Send for Owned {}
// SAFETY: the calls made through a shared process handle are thread safe.
unsafe impl Sync for Owned {}

fn nt_success(status: NTSTATUS) -> bool {
    status >= 0
}

fn last_error() -> u32 {
    // SAFETY: GetLastError has no preconditions.
    unsafe { GetLastError() }
}

fn open_process(pid: u32, access: u32) -> Result<Owned, u32> {
    // SAFETY: OpenProcess has no memory preconditions; a null handle means failure.
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        Err(last_error())
    } else {
        Ok(Owned(handle))
    }
}

fn from_wide(units: &[u16]) -> PathBuf {
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    PathBuf::from(OsString::from_wide(&units[..end]))
}

struct Entry {
    pid: u32,
    ppid: u32,
    exe: String,
}

fn snapshot() -> Option<Vec<Entry>> {
    // SAFETY: the snapshot handle is checked and closed by `Owned`.
    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return None;
    }
    let snapshot = Owned(handle);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    let mut found = Vec::new();
    // SAFETY: the entry is plain data with dwSize set, as the call requires.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more {
        found.push(Entry {
            pid: entry.th32ProcessID,
            ppid: entry.th32ParentProcessID,
            exe: from_wide(&entry.szExeFile).to_string_lossy().into_owned(),
        });
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    (!found.is_empty()).then_some(found)
}

fn alive(process: &Owned) -> bool {
    // SAFETY: a zero timeout only polls the process handle.
    unsafe { WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT }
}

fn creation_time(process: &Owned) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: every out pointer is a valid FILETIME.
    if unsafe { GetProcessTimes(process.0, created, exited, kernel, user) } == 0 {
        return None;
    }
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

#[repr(C)]
struct BasicInformation {
    exit_status: NTSTATUS,
    peb: usize,
    affinity: usize,
    priority: i32,
    pid: usize,
    ppid: usize,
}

fn basic_information(process: &Owned) -> Option<BasicInformation> {
    // SAFETY: the struct is plain data.
    let mut info: BasicInformation = unsafe { std::mem::zeroed() };
    let mut length = 0;
    // SAFETY: the buffer is `info` and its size is passed.
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessBasicInformation,
            (&raw mut info).cast(),
            std::mem::size_of::<BasicInformation>() as u32,
            &mut length,
        )
    };
    nt_success(status).then_some(info)
}

/// The process's command line, which `ProcessCommandLineInformation` returns as a
/// UNICODE_STRING followed by its characters.
fn command_line(process: &Owned) -> Option<Vec<u16>> {
    let mut buffer: Vec<u64> = vec![0; 256];
    for _ in 0..4 {
        let bytes = (buffer.len() * 8) as u32;
        let mut needed = 0;
        // SAFETY: the buffer holds `bytes` bytes.
        let status = unsafe {
            NtQueryInformationProcess(
                process.0,
                ProcessCommandLineInformation,
                buffer.as_mut_ptr().cast(),
                bytes,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            buffer.resize((needed as usize).div_ceil(8) + 1, 0);
            continue;
        }
        if !nt_success(status) {
            return None;
        }
        let base = buffer.as_ptr() as usize;
        let end = base + buffer.len() * 8;
        // SAFETY: the buffer starts with a UNICODE_STRING written by the call.
        let (length, text) = unsafe {
            let string = &*buffer
                .as_ptr()
                .cast::<windows_sys::Win32::Foundation::UNICODE_STRING>();
            (usize::from(string.Length), string.Buffer as usize)
        };
        if text < base || text + length > end || text % 2 != 0 {
            return None;
        }
        // SAFETY: the characters lie inside the buffer, as just checked.
        let units = unsafe { std::slice::from_raw_parts(text as *const u16, length / 2) };
        return Some(units.to_vec());
    }
    None
}

/// Splits a command line the way the C runtime does, keeping the first `limit`
/// arguments.
pub fn split_command_line(line: &[u16], limit: usize) -> Vec<OsString> {
    let quote = u16::from(b'"');
    let backslash = u16::from(b'\\');
    let blank = |unit: u16| unit == u16::from(b' ') || unit == u16::from(b'\t');
    let mut args = Vec::new();
    let mut index = 0;
    let mut first = true;
    while args.len() < limit {
        while index < line.len() && blank(line[index]) {
            index += 1;
        }
        if index >= line.len() {
            break;
        }
        let mut arg = Vec::new();
        let mut quoted = false;
        if first {
            // The program name ends at the next quote or blank; backslashes are literal.
            first = false;
            while index < line.len() {
                let unit = line[index];
                index += 1;
                if unit == quote {
                    quoted = !quoted;
                } else if blank(unit) && !quoted {
                    break;
                } else {
                    arg.push(unit);
                }
            }
            args.push(OsString::from_wide(&arg));
            continue;
        }
        while index < line.len() {
            let unit = line[index];
            if unit == backslash {
                let mut count = 0;
                while index < line.len() && line[index] == backslash {
                    count += 1;
                    index += 1;
                }
                if index < line.len() && line[index] == quote {
                    arg.extend(std::iter::repeat_n(backslash, count / 2));
                    if count % 2 == 1 {
                        arg.push(quote);
                        index += 1;
                    }
                } else {
                    arg.extend(std::iter::repeat_n(backslash, count));
                }
                continue;
            }
            if unit == quote {
                if quoted && line.get(index + 1) == Some(&quote) {
                    arg.push(quote);
                    index += 2;
                    continue;
                }
                quoted = !quoted;
                index += 1;
                continue;
            }
            if blank(unit) && !quoted {
                break;
            }
            arg.push(unit);
            index += 1;
        }
        args.push(OsString::from_wide(&arg));
    }
    args
}

fn read_memory(process: &Owned, address: usize, buffer: &mut [u8]) -> bool {
    let mut read = 0;
    // SAFETY: the buffer is writable for its length; a bad address only fails the call.
    let ok = unsafe {
        ReadProcessMemory(
            process.0,
            address as *const c_void,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut read,
        )
    } != 0;
    ok && read == buffer.len()
}

fn read_usize(process: &Owned, address: usize, wide: bool) -> Option<usize> {
    if wide {
        let mut bytes = [0u8; 8];
        read_memory(process, address, &mut bytes).then(|| u64::from_le_bytes(bytes) as usize)
    } else {
        let mut bytes = [0u8; 4];
        read_memory(process, address, &mut bytes).then(|| u32::from_le_bytes(bytes) as usize)
    }
}

/// Reads a UNICODE_STRING of the target's bitness at `address`.
fn read_unicode_string(process: &Owned, address: usize, wide: bool) -> Option<Vec<u16>> {
    let mut header = [0u8; 16];
    let size = if wide { 16 } else { 8 };
    if !read_memory(process, address, &mut header[..size]) {
        return None;
    }
    let length = usize::from(u16::from_le_bytes([header[0], header[1]]));
    let text = if wide {
        u64::from_le_bytes(header[8..16].try_into().ok()?) as usize
    } else {
        u32::from_le_bytes(header[4..8].try_into().ok()?) as usize
    };
    if length == 0 || length % 2 != 0 || length > 0x10000 {
        return (length == 0).then(Vec::new);
    }
    let mut bytes = vec![0u8; length];
    if !read_memory(process, text, &mut bytes) {
        return None;
    }
    Some(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect(),
    )
}

/// The working folder from the process parameters in the target's PEB; a 32-bit
/// process on 64-bit Windows keeps its own in the 32-bit PEB.
#[cfg(target_pointer_width = "64")]
fn current_directory(process: &Owned) -> Option<PathBuf> {
    let mut peb32: usize = 0;
    let mut length = 0;
    // SAFETY: the buffer is `peb32` and its size is passed.
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessWow64Information,
            (&raw mut peb32).cast(),
            std::mem::size_of::<usize>() as u32,
            &mut length,
        )
    };
    if !nt_success(status) {
        return None;
    }
    let (parameters, offset, wide) = if peb32 != 0 {
        (read_usize(process, peb32 + 0x10, false)?, 0x24, false)
    } else {
        let peb = basic_information(process)?.peb;
        (read_usize(process, peb + 0x20, true)?, 0x38, true)
    };
    if parameters == 0 {
        return None;
    }
    let units = read_unicode_string(process, parameters + offset, wide)?;
    (!units.is_empty()).then(|| from_wide(&units))
}

#[cfg(not(target_pointer_width = "64"))]
fn current_directory(_process: &Owned) -> Option<PathBuf> {
    None
}

fn image_path(process: &Owned) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 1024];
    for _ in 0..3 {
        let mut size = buffer.len() as u32;
        // SAFETY: the buffer holds `size` characters.
        if unsafe { QueryFullProcessImageNameW(process.0, 0, buffer.as_mut_ptr(), &mut size) } != 0
        {
            return Some(from_wide(&buffer[..size as usize]));
        }
        buffer.resize(buffer.len() * 4, 0);
    }
    None
}

/// A copy of a SID, kept in a buffer aligned for the SID structure.
struct Sid(Vec<u32>);

impl Sid {
    fn copy(sid: PSID) -> Option<Self> {
        if sid.is_null() {
            return None;
        }
        // SAFETY: the SID came from the system and is valid.
        let length = unsafe { GetLengthSid(sid) } as usize;
        let mut buffer = vec![0u32; length.div_ceil(4)];
        // SAFETY: the buffer holds at least `length` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(sid.cast::<u8>(), buffer.as_mut_ptr().cast(), length)
        };
        Some(Self(buffer))
    }

    fn as_psid(&self) -> PSID {
        self.0.as_ptr() as PSID
    }

    fn equals(&self, other: PSID) -> bool {
        // SAFETY: both SIDs are valid for the call.
        !other.is_null() && unsafe { EqualSid(self.as_psid(), other) } != 0
    }
}

fn token_user(process: HANDLE) -> Option<Sid> {
    let mut token = std::ptr::null_mut();
    // SAFETY: the token handle is checked and closed by `Owned`.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = Owned(token);
    let mut buffer: Vec<u64> = vec![0; 32];
    let mut needed = 0;
    for _ in 0..2 {
        // SAFETY: the buffer holds the size passed.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        } != 0;
        if ok {
            // SAFETY: the call wrote a TOKEN_USER at the start of the buffer.
            let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
            return Sid::copy(user.User.Sid);
        }
        buffer.resize((needed as usize).div_ceil(8) + 1, 0);
    }
    None
}

fn current_user() -> Option<Sid> {
    // SAFETY: the pseudo handle of this process needs no closing.
    token_user(unsafe { GetCurrentProcess() })
}

/// Whether each process belongs to `user`, from the terminal services list, which
/// names the owner of every process without opening it; `None` for a process whose
/// owner the list could not read. `None` when the list is unavailable.
fn owners(user: &Sid) -> Option<HashMap<u32, Option<bool>>> {
    let mut level = 1;
    let mut list: *mut u16 = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the out pointers are valid; the list is freed below.
    let ok = unsafe {
        WTSEnumerateProcessesExW(
            WTS_CURRENT_SERVER_HANDLE,
            &mut level,
            WTS_ANY_SESSION,
            &mut list,
            &mut count,
        )
    } != 0;
    if !ok || list.is_null() {
        return None;
    }
    // SAFETY: level 1 fills `count` WTS_PROCESS_INFO_EXW entries.
    let entries =
        unsafe { std::slice::from_raw_parts(list.cast::<WTS_PROCESS_INFO_EXW>(), count as usize) };
    let owners = entries
        .iter()
        .map(|entry| {
            let mine = (!entry.pUserSid.is_null()).then(|| user.equals(entry.pUserSid));
            (entry.ProcessId, mine)
        })
        .collect();
    // SAFETY: the list came from WTSEnumerateProcessesExW with this count.
    unsafe { WTSFreeMemoryExW(WTSTypeProcessInfoLevel1, list.cast(), count) };
    Some(owners)
}

/// Who owns a process, when the terminal services list did not say.
enum Owner {
    User,
    Other,
    Gone,
    Unknown,
}

fn owner_by_token(pid: u32, user: &Sid) -> Owner {
    let process = match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Ok(process) => process,
        Err(error) if is_gone(error) => return Owner::Gone,
        Err(_) => return Owner::Unknown,
    };
    match token_user(process.0) {
        Some(sid) if user.equals(sid.as_psid()) => Owner::User,
        Some(_) => Owner::Other,
        None => Owner::Unknown,
    }
}

fn is_gone(error: u32) -> bool {
    error == ERROR_INVALID_PARAMETER
}

/// The processes of the current user other than this one, each opened with `access`.
/// Processes of this user that could not be opened set the `skipped` flag; `None` when
/// the process list itself could not be read.
struct UserProcesses {
    opened: Vec<(Entry, Owned)>,
    skipped: bool,
}

fn user_processes_opened(access: u32) -> Option<UserProcesses> {
    let entries = snapshot()?;
    let user = current_user()?;
    let owners = owners(&user);
    let own = std::process::id();
    let mut opened = Vec::new();
    let mut skipped = false;
    for entry in entries {
        if entry.pid == own || entry.pid == 0 || entry.pid == 4 {
            continue;
        }
        let mine = match owners.as_ref().and_then(|owners| owners.get(&entry.pid)) {
            Some(&Some(mine)) => Some(mine),
            _ => match owner_by_token(entry.pid, &user) {
                Owner::User => Some(true),
                Owner::Other => Some(false),
                Owner::Gone | Owner::Unknown => None,
            },
        };
        if mine == Some(false) {
            continue;
        }
        match open_process(entry.pid, access) {
            Ok(process) if mine == Some(true) => opened.push((entry, process)),
            Ok(process) => match token_user(process.0) {
                Some(sid) if user.equals(sid.as_psid()) => opened.push((entry, process)),
                Some(_) => {}
                None => skipped = true,
            },
            Err(error) if is_gone(error) => {}
            Err(_) => skipped = true,
        }
    }
    Some(UserProcesses { opened, skipped })
}

/// Case-insensitive, as Windows paths are.
pub fn path_inside(path: &Path, dir: &Path) -> bool {
    let fold =
        |component: std::path::Component| component.as_os_str().to_string_lossy().to_lowercase();
    let mut path = path.components();
    dir.components()
        .all(|part| path.next().map(fold) == Some(fold(part)))
}

/// A folder and its canonical form; a path is inside when it is under either.
struct Inside {
    dir: PathBuf,
    canonical: Option<PathBuf>,
}

impl Inside {
    fn contains(&self, path: &Path) -> bool {
        path_inside(path, &self.dir)
            || self
                .canonical
                .as_deref()
                .is_some_and(|dir| path_inside(path, dir))
    }
}

fn simplify(path: PathBuf) -> PathBuf {
    super::windows::simplify_verbatim(path)
}

/// The long form of a path that may hold 8.3 short names (`C:\\PROGRA~1`), as a working
/// folder can; the path itself when it cannot be read.
fn long_path(path: PathBuf) -> PathBuf {
    let short = super::windows::wide(&path);
    let mut buffer = vec![0u16; 512];
    for _ in 0..3 {
        // SAFETY: the input is NUL-terminated and the buffer holds the length passed.
        let length =
            unsafe { GetLongPathNameW(short.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) }
                as usize;
        if length == 0 {
            return path;
        }
        if length < buffer.len() {
            return simplify(from_wide(&buffer[..length]));
        }
        buffer.resize(length + 1, 0);
    }
    path
}

/// Entries looked at before the open-file check gives up on a folder as too large.
const MAX_ENTRIES: usize = 1_000_000;
const MAX_PIDS_PER_FILE: usize = 1 << 16;
/// How long the open-file check may walk one folder. A single file system call that
/// stalls (a network share, a scanner) cannot be cut short; the walk stops after it.
const WALK_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// What the open-file check could see: every process that holds something in the
/// folder open, whoever it belongs to.
#[derive(Default)]
struct OpenFiles {
    holders: HashMap<u32, PathBuf>,
    unreadable: bool,
    unsupported: bool,
    too_many: bool,
    too_slow: bool,
}

/// Why the file system gave no list of the processes using a file.
#[derive(Debug, PartialEq, Eq)]
enum Unanswered {
    /// This file system cannot tell, for any of its files.
    Unsupported,
    /// The query failed or its answer did not add up.
    Failed,
}

/// The processes holding a handle to `file`, inherited and duplicated handles included.
fn processes_using(file: &std::fs::File) -> Result<Vec<u32>, Unanswered> {
    let mut buffer: Vec<usize> = vec![0; 64];
    loop {
        let mut status_block = IO_STATUS_BLOCK::default();
        let capacity = buffer.len() * std::mem::size_of::<usize>();
        // SAFETY: the buffer is writable for the length passed; the answer starts with
        // the count, padded to a pointer-sized word, followed by the process ids.
        let status = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle(),
                &mut status_block,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
                FileProcessIdsUsingFileInformation,
            )
        };
        if (status == STATUS_INFO_LENGTH_MISMATCH || status == STATUS_BUFFER_OVERFLOW)
            && buffer.len() < MAX_PIDS_PER_FILE
        {
            buffer.resize(buffer.len() * 4, 0);
            continue;
        }
        if [
            STATUS_INVALID_PARAMETER,
            STATUS_NOT_IMPLEMENTED,
            STATUS_NOT_SUPPORTED,
            STATUS_INVALID_DEVICE_REQUEST,
            STATUS_INVALID_INFO_CLASS,
        ]
        .contains(&status)
        {
            return Err(Unanswered::Unsupported);
        }
        if !nt_success(status) {
            return Err(Unanswered::Failed);
        }
        return pids_in_reply(&buffer, status_block.Information);
    }
}

/// The process ids in a reply of `written` bytes, refused unless the count and every
/// id it announces were written.
fn pids_in_reply(buffer: &[usize], written: usize) -> Result<Vec<u32>, Unanswered> {
    let word = std::mem::size_of::<usize>();
    if written < word || written > std::mem::size_of_val(buffer) {
        return Err(Unanswered::Failed);
    }
    let count = buffer[0] as u32 as usize;
    if count > buffer.len() - 1 || word * (1 + count) > written {
        return Err(Unanswered::Failed);
    }
    Ok(buffer[1..=count].iter().map(|&pid| pid as u32).collect())
}

fn record(file: &std::fs::File, path: &Path, found: &mut OpenFiles) {
    match processes_using(file) {
        Ok(pids) => {
            for pid in pids {
                found.holders.entry(pid).or_insert_with(|| path.to_owned());
            }
        }
        Err(Unanswered::Unsupported) => found.unsupported = true,
        Err(Unanswered::Failed) => found.unreadable = true,
    }
}

/// Opens the entry `name` of the open folder `parent` itself, a link not followed, only
/// to read its attributes. Opening by name inside a handle keeps the walk in the folder
/// it listed, even if a folder on its path is swapped for a junction meanwhile.
fn open_entry(parent: &std::fs::File, name: &[u16]) -> Result<std::fs::File, NTSTATUS> {
    use std::os::windows::io::FromRawHandle;
    let bytes = u16::try_from(name.len() * 2).map_err(|_| STATUS_INVALID_PARAMETER)?;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_ptr().cast_mut(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut handle = std::ptr::null_mut();
    let mut status_block = IO_STATUS_BLOCK::default();
    // SAFETY: every pointer refers to a live local for the duration of the call; the
    // handle is owned by a File once the call succeeds.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut status_block,
            std::ptr::null(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    if !nt_success(status) {
        return Err(status);
    }
    // SAFETY: the call returned a handle that nothing else owns.
    Ok(unsafe { std::fs::File::from_raw_handle(handle) })
}

/// A name that is gone by the time it is opened is no longer in the folder.
fn vanished(status: NTSTATUS) -> bool {
    status == STATUS_OBJECT_NAME_NOT_FOUND
        || status == STATUS_OBJECT_PATH_NOT_FOUND
        || status == STATUS_DELETE_PENDING
}

struct Listed {
    name: Vec<u16>,
    attributes: u32,
}

/// The entries of the open folder `dir`, `.` and `..` left out.
fn list(dir: &std::fs::File) -> Result<Vec<Listed>, NTSTATUS> {
    let mut buffer: Vec<u64> = vec![0; 8192];
    let mut entries = Vec::new();
    let mut restart = true;
    let name_offset = std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, FileName);
    loop {
        let mut status_block = IO_STATUS_BLOCK::default();
        let capacity = buffer.len() * 8;
        // SAFETY: the buffer is writable for the length passed; the handle was opened
        // for synchronous I/O, so the call has finished when it returns.
        let status = unsafe {
            NtQueryDirectoryFile(
                dir.as_raw_handle(),
                std::ptr::null_mut(),
                None,
                std::ptr::null(),
                &mut status_block,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
                FileFullDirectoryInformation,
                false,
                std::ptr::null(),
                restart,
            )
        };
        restart = false;
        if status == STATUS_NO_MORE_FILES {
            return Ok(entries);
        }
        if !nt_success(status) {
            return Err(status);
        }
        let written = status_block.Information.min(capacity);
        let bytes = buffer.as_ptr().cast::<u8>();
        let mut offset = 0;
        loop {
            if offset + name_offset > written {
                return Err(STATUS_INVALID_PARAMETER);
            }
            // SAFETY: the header lies inside the written part of the buffer.
            let entry = unsafe {
                std::ptr::read_unaligned(bytes.add(offset).cast::<FILE_FULL_DIR_INFORMATION>())
            };
            let length = entry.FileNameLength as usize;
            if offset + name_offset + length > written || !length.is_multiple_of(2) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            // SAFETY: the name lies inside the written part of the buffer, as just checked.
            let name: Vec<u16> =
                unsafe { std::slice::from_raw_parts(bytes.add(offset + name_offset), length) }
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .collect();
            let dot = u16::from(b'.');
            if name != [dot] && name != [dot, dot] {
                entries.push(Listed {
                    name,
                    attributes: entry.FileAttributes,
                });
            }
            if entry.NextEntryOffset == 0 {
                break;
            }
            offset += entry.NextEntryOffset as usize;
        }
    }
}

/// Opens a folder met during the walk for listing, by its path, and refuses it unless
/// it is not a link and is still the folder seen inside its parent (`identity`). The
/// folder walked itself (no identity) is opened through links, as the user named it.
fn open_listed(path: &Path, identity: Option<FileIdentity>) -> Option<std::fs::File> {
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
    if identity.is_some() {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    let dir = std::fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(flags)
        .open(path)
        .ok()?;
    if let Some(identity) = identity {
        let link = super::windows::reparse_tag(&dir).ok()?.is_some();
        if link || super::windows::identity_of_handle(&dir) != Some(identity) {
            return None;
        }
    }
    Some(dir)
}

/// Every file and folder under `dir`, links not followed, that some process holds open.
///
/// The system handle table would list every handle at once, but reading a handle's
/// path means duplicating it into this process, and a duplicate keeps the file object
/// open: another program that closes its handle and then renames or deletes the file
/// (git renaming `config.lock` over `config`) fails while the copy lives. Asking the
/// file system which processes use each file opens only files inside the folder, with
/// attribute access that takes part in no sharing check, and never touches another
/// program's handles. Each such open lasts one query; a program that replaces that very
/// file in that instant by a rename refusing an open target gets an error, which Git
/// for Windows retries.
fn open_files_inside(dir: &Path, budget: std::time::Duration) -> OpenFiles {
    let mut found = OpenFiles::default();
    let deadline = std::time::Instant::now() + budget;
    let mut pending = vec![(dir.to_owned(), None)];
    let mut seen = 0;
    while let Some((path, identity)) = pending.pop() {
        let Some(folder) = open_listed(&path, identity) else {
            found.unreadable |= path.symlink_metadata().is_ok();
            continue;
        };
        if identity.is_none() {
            record(&folder, &path, &mut found);
        }
        let entries = match list(&folder) {
            Ok(entries) => entries,
            Err(status) => {
                found.unreadable |= !vanished(status);
                continue;
            }
        };
        for entry in entries {
            if found.unsupported {
                return found;
            }
            seen += 1;
            if seen > MAX_ENTRIES {
                found.too_many = true;
                return found;
            }
            if std::time::Instant::now() >= deadline {
                found.too_slow = true;
                return found;
            }
            let child = path.join(OsString::from_wide(&entry.name));
            let opened = match open_entry(&folder, &entry.name) {
                Ok(opened) => opened,
                Err(status) => {
                    found.unreadable |= !vanished(status);
                    continue;
                }
            };
            record(&opened, &child, &mut found);
            let listed_as_folder = entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
                && entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0;
            let still_a_folder = opened.metadata().is_ok_and(|metadata| metadata.is_dir())
                && super::windows::reparse_tag(&opened).is_ok_and(|tag| tag.is_none());
            if listed_as_folder && still_a_folder {
                match super::windows::identity_of_handle(&opened) {
                    Some(identity) => pending.push((child, Some(identity))),
                    None => found.unreadable = true,
                }
            }
        }
    }
    found
}

/// Turns the holders found by the walk into processes. The process list was read
/// before the walk, so a holder missing from it started meanwhile or could not be
/// placed then: it is looked up again, and one whose owner cannot be told makes the
/// check partial rather than being left out. `true` when such a holder was met.
fn attribute_holders(
    holders: HashMap<u32, PathBuf>,
    candidates: &mut HashMap<u32, String>,
    found: &mut Vec<Process>,
) -> bool {
    let own = std::process::id();
    let mut late = Vec::new();
    for (pid, path) in holders {
        if pid == own || pid == 0 || pid == 4 || found.iter().any(|process| process.pid == pid) {
            continue;
        }
        match candidates.remove(&pid) {
            Some(command) => found.push(Process {
                pid,
                command,
                cwd: path,
            }),
            None => late.push((pid, path)),
        }
    }
    if late.is_empty() {
        return false;
    }
    let Some(user) = current_user() else {
        return true;
    };
    let owners = owners(&user);
    let names: HashMap<u32, String> = snapshot()
        .unwrap_or_default()
        .into_iter()
        .map(|entry| (entry.pid, entry.exe))
        .collect();
    let mut unknown = false;
    for (pid, path) in late {
        let owner = match owners.as_ref().and_then(|owners| owners.get(&pid)) {
            Some(&Some(true)) => Owner::User,
            Some(&Some(false)) => Owner::Other,
            _ => owner_by_token(pid, &user),
        };
        match owner {
            Owner::User => found.push(Process {
                pid,
                command: names.get(&pid).cloned().unwrap_or_default(),
                cwd: path,
            }),
            Owner::Other | Owner::Gone => {}
            Owner::Unknown => unknown = true,
        }
    }
    unknown
}

/// Processes of the current user, other than this one, whose working folder, program
/// file or an open file or folder handle is inside `dir`, sorted by pid. Other users'
/// processes are left out, as on the other systems.
pub fn processes_inside(dir: &Path) -> (Vec<Process>, Support) {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ | PROCESS_SYNCHRONIZE;
    let Some(UserProcesses { opened, skipped }) = user_processes_opened(access) else {
        return (
            Vec::new(),
            Support::Unsupported("the process list could not be read"),
        );
    };
    let inside = Inside {
        dir: dir.to_owned(),
        canonical: super::canonicalize(dir).ok(),
    };
    let mut found = Vec::new();
    let mut unread_folder = false;
    let mut candidates = HashMap::new();
    for (entry, process) in opened {
        let cwd = current_directory(&process).map(long_path);
        if cwd.is_none() && alive(&process) {
            unread_folder = true;
        }
        let hit = cwd
            .filter(|cwd| inside.contains(cwd))
            .or_else(|| image_path(&process).filter(|image| inside.contains(image)));
        match hit {
            Some(path) => found.push(Process {
                pid: entry.pid,
                command: entry.exe,
                cwd: path,
            }),
            None => {
                candidates.insert(entry.pid, entry.exe);
            }
        }
    }
    let open = open_files_inside(dir, WALK_BUDGET);
    let unknown_holder = attribute_holders(open.holders, &mut candidates, &mut found);
    found.sort_by_key(|process| process.pid);
    let support = if skipped {
        Support::Partial(
            "some of this user's processes run elevated or are protected and could not be \
             inspected",
        )
    } else if unknown_holder {
        Support::Partial("a program that could not be identified holds a file in this folder open")
    } else if open.unsupported {
        Support::Partial(
            "the file system of this folder cannot tell which programs hold its files open",
        )
    } else if open.too_many {
        Support::Partial("the folder holds too many files to check every open one")
    } else if open.too_slow {
        Support::Partial("checking the folder for open files took too long")
    } else if unread_folder || open.unreadable {
        Support::Partial(
            "the working folder of some processes or some files of the folder could not be read",
        )
    } else {
        Support::Full
    };
    (found, support)
}

/// One of this user's processes as the hub's process table needs it.
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: u32,
    /// The first [`ARGS_KEPT`] arguments, separated by NUL bytes, as in procfs.
    pub cmdline: Vec<u8>,
}

fn join_args(args: &[OsString]) -> Vec<u8> {
    let mut cmdline = Vec::new();
    for arg in args {
        cmdline.extend_from_slice(arg.to_string_lossy().as_bytes());
        cmdline.push(0);
    }
    cmdline
}

fn cmdline_of(process: &Owned, exe: &str) -> Vec<u8> {
    match command_line(process) {
        Some(line) if !line.is_empty() => join_args(&split_command_line(&line, ARGS_KEPT)),
        _ => join_args(&[OsString::from(exe)]),
    }
}

/// This user's processes with their arguments; `None` when the process list cannot be
/// read, and `skipped` when some of this user's processes could not be opened.
pub fn user_processes() -> Option<(Vec<ProcessInfo>, bool)> {
    let UserProcesses { opened, skipped } =
        user_processes_opened(PROCESS_QUERY_LIMITED_INFORMATION)?;
    let processes = opened
        .into_iter()
        .map(|(entry, process)| ProcessInfo {
            pid: entry.pid,
            ppid: entry.ppid,
            cmdline: cmdline_of(&process, &entry.exe),
        })
        .collect();
    Some((processes, skipped))
}

/// The parent and the creation time (a FILETIME) of a running process.
pub fn process_stat(pid: u32) -> Option<(u32, u64)> {
    let process =
        open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE).ok()?;
    if !alive(&process) {
        return None;
    }
    let started = creation_time(&process)?;
    let ppid = basic_information(&process).map_or(0, |info| info.ppid as u32);
    Some((ppid, started))
}

pub fn process_cmdline(pid: u32) -> Option<Vec<u8>> {
    let process =
        open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE).ok()?;
    if !alive(&process) {
        return None;
    }
    Some(join_args(&split_command_line(
        &command_line(&process)?,
        ARGS_KEPT,
    )))
}

pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ).ok()?;
    current_directory(&process).map(|cwd| long_path(simplify(cwd)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::time::Duration;

    fn split(line: &str) -> Vec<String> {
        let units: Vec<u16> = std::ffi::OsStr::new(line).encode_wide().collect();
        split_command_line(&units, 16)
            .into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect()
    }

    #[test]
    fn command_lines_split_like_the_c_runtime() {
        assert_eq!(
            split(r#""C:\Program Files\nodejs\node.exe" C:\x\codex.js resume 0199-ab"#),
            [
                r"C:\Program Files\nodejs\node.exe",
                r"C:\x\codex.js",
                "resume",
                "0199-ab"
            ]
        );
        assert_eq!(
            split(r#"C:\a\b\claude.exe "a b" c\"d"#),
            [r"C:\a\b\claude.exe", "a b", "c\"d"]
        );
        assert_eq!(split(r#"x "a\\" b"#), ["x", r"a\", "b"]);
        assert_eq!(split(r#"x a\\b "#), ["x", r"a\\b"]);
        assert_eq!(split("x"), ["x"]);
        assert!(split("   ").is_empty());
    }

    #[test]
    fn paths_compare_without_case() {
        assert!(path_inside(
            Path::new(r"C:\Users\A\Proj\src"),
            Path::new(r"c:\users\a\proj")
        ));
        assert!(!path_inside(
            Path::new(r"C:\Users\A\Project"),
            Path::new(r"C:\Users\A\Proj")
        ));
    }

    fn ping(dir: &Path) -> std::process::Child {
        std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .current_dir(dir)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn a_child_working_inside_a_folder_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = ping(dir.path());
        std::thread::sleep(Duration::from_millis(300));
        let (found, support) = processes_inside(dir.path());
        let _ = child.kill();
        let _ = child.wait();
        assert!(!matches!(support, Support::Unsupported(_)), "{support:?}");
        let process = found
            .iter()
            .find(|process| process.pid == child.id())
            .expect("the child is listed");
        assert!(
            process.command.to_lowercase().contains("ping"),
            "{}",
            process.command
        );
    }

    #[test]
    fn an_open_file_inside_a_folder_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let held = std::fs::File::create(dir.path().join("held.txt")).unwrap();
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .current_dir(elsewhere.path())
            .stdout(held)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let (found, support) = processes_inside(dir.path());
        let _ = child.kill();
        let _ = child.wait();
        assert!(!matches!(support, Support::Unsupported(_)), "{support:?}");
        assert!(
            found.iter().any(|process| process.pid == child.id()),
            "{found:?} {support:?}"
        );
    }

    #[test]
    fn an_unrelated_folder_finds_nothing_of_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut child = ping(other.path());
        std::thread::sleep(Duration::from_millis(300));
        let (found, support) = processes_inside(dir.path());
        let _ = child.kill();
        let _ = child.wait();
        assert!(found.iter().all(|process| process.pid != child.id()));
        // Full or Partial depends on the machine (elevated or protected processes, an
        // unreadable file); the check must have run either way.
        assert!(
            !matches!(support, Support::Unsupported(_)),
            "{support:?} {found:?}"
        );
    }

    #[test]
    fn a_reply_is_used_only_as_far_as_it_was_written() {
        let word = std::mem::size_of::<usize>();
        let buffer = [2, 40, 41, 0];
        assert_eq!(pids_in_reply(&buffer, 3 * word), Ok(vec![40, 41]));
        assert_eq!(pids_in_reply(&buffer, 2 * word), Err(Unanswered::Failed));
        assert_eq!(pids_in_reply(&buffer, 0), Err(Unanswered::Failed));
        assert_eq!(pids_in_reply(&buffer, 5 * word), Err(Unanswered::Failed));
        assert_eq!(pids_in_reply(&[9, 1, 2], 3 * word), Err(Unanswered::Failed));
        assert_eq!(pids_in_reply(&[0, 0], word), Ok(vec![]));
    }

    #[test]
    fn a_holder_missing_from_the_process_list_is_still_found() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("deeper")).unwrap();
        let held = std::fs::File::create(dir.path().join("deeper").join("held.txt")).unwrap();
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .current_dir(elsewhere.path())
            .stdout(held)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let open = open_files_inside(dir.path(), WALK_BUDGET);
        let mut found = Vec::new();
        let unknown = attribute_holders(open.holders, &mut HashMap::new(), &mut found);
        let _ = child.kill();
        let _ = child.wait();
        let process = found
            .iter()
            .find(|process| process.pid == child.id())
            .expect("the late holder is listed");
        assert!(process.command.to_lowercase().contains("ping"), "{found:?}");
        assert!(process.cwd.ends_with("held.txt"), "{found:?}");
        assert!(!unknown);
    }

    #[test]
    fn a_walk_out_of_time_is_partial() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        let open = open_files_inside(dir.path(), Duration::ZERO);
        assert!(open.too_slow);
        let open = open_files_inside(dir.path(), WALK_BUDGET);
        assert!(!open.too_slow && !open.unreadable && !open.unsupported);
    }

    #[test]
    fn the_walk_stays_out_of_junctions_even_when_swapped_in() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let held = std::fs::File::create(elsewhere.path().join("held.txt")).unwrap();
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .current_dir(elsewhere.path())
            .stdout(held)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let vendor = dir.path().join("vendor");
        std::fs::create_dir(&vendor).unwrap();
        let seen = super::super::windows::identity_of_handle(
            &super::super::windows::open_for_attributes(&vendor, false).unwrap(),
        );
        assert!(open_listed(&vendor, seen).is_some());
        std::fs::remove_dir(&vendor).unwrap();
        super::super::point_junction(&vendor, elsewhere.path()).unwrap();
        assert!(open_listed(&vendor, seen).is_none());
        let open = open_files_inside(dir.path(), WALK_BUDGET);
        let _ = child.kill();
        let _ = child.wait();
        assert!(!open.holders.contains_key(&child.id()));
        assert!(!open.holders.values().any(|path| path.ends_with("held.txt")));
    }

    #[test]
    fn the_hub_table_reads_start_times_and_command_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = ping(dir.path());
        std::thread::sleep(Duration::from_millis(300));
        let pid = child.id();
        let (ppid, started) = process_stat(pid).unwrap();
        assert_eq!(ppid, std::process::id());
        assert!(started > 0);
        assert_eq!(process_stat(pid).unwrap().1, started);
        let cmdline = process_cmdline(pid).unwrap();
        assert!(String::from_utf8_lossy(&cmdline).contains("127.0.0.1"));
        let cwd = process_cwd(pid).unwrap();
        let long = long_path(super::super::canonicalize(dir.path()).unwrap());
        assert!(path_inside(&cwd, &long), "{cwd:?} {long:?}");
        let (listed, _) = user_processes().unwrap();
        assert!(listed.iter().any(|process| process.pid == pid));
        let _ = child.kill();
        let _ = child.wait();
        assert!(process_stat(pid).is_none());
    }
}
