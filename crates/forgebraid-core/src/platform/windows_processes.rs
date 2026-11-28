//! Windows: the process list (Toolhelp), owners (WTS and tokens), start times, command
//! lines and working folders (the PEB), and open file handles (the system handle table).

use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
    ProcessWow64Information,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, FILETIME, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, NTSTATUS, STATUS_INFO_LENGTH_MISMATCH, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetLengthSid, GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_NAME_NORMALIZED, FILE_NAME_OPENED, FILE_TYPE_DISK,
    GetFileType, GetFinalPathNameByHandleW, GetLongPathNameW, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_PROCESS_INFO_EXW, WTSEnumerateProcessesExW, WTSFreeMemoryExW,
    WTSTypeProcessInfoLevel1,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_DUP_HANDLE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
    QueryFullProcessImageNameW, WaitForSingleObject,
};

use super::{Process, Support};

const SYSTEM_EXTENDED_HANDLE_INFORMATION: i32 = 64;
const WTS_ANY_SESSION: u32 = 0xFFFF_FFFE;
const HANDLE_TABLE_CAP: usize = 1 << 30;
/// How long one handle may take to answer before it counts as hung, as a handle to a
/// synchronous pipe with a pending read does.
const HANDLE_STALL: Duration = Duration::from_secs(2);
const MAX_STALLS: usize = 3;
/// Hung workers left behind by earlier scans that have not finished yet; past this
/// limit open handles are not scanned at all, so a long-running app cannot pile them up.
const MAX_ABANDONED: usize = 4;
static ABANDONED: AtomicUsize = AtomicUsize::new(0);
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
    Unknown,
}

fn owner_by_token(pid: u32, user: &Sid) -> Owner {
    let Ok(process) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return Owner::Unknown;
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
                Owner::Unknown => None,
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
    use std::os::windows::ffi::OsStrExt;
    let short: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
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
            return from_wide(&buffer[..length]);
        }
        buffer.resize(length + 1, 0);
    }
    path
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HandleEntry {
    object: usize,
    pid: usize,
    handle: usize,
    access: u32,
    back_trace: u16,
    type_index: u16,
    attributes: u32,
    reserved: u32,
}

/// Every handle in the system with its owner and object type.
fn handle_table() -> Option<Vec<HandleEntry>> {
    let mut buffer: Vec<u64> = vec![0; 1 << 17];
    loop {
        let bytes = buffer.len() * 8;
        let mut needed = 0;
        // SAFETY: the buffer holds `bytes` bytes.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_EXTENDED_HANDLE_INFORMATION,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let wanted = (needed as usize).max(bytes * 2) + (1 << 16);
            if wanted > HANDLE_TABLE_CAP {
                return None;
            }
            buffer = vec![0; wanted.div_ceil(8)];
            continue;
        }
        if !nt_success(status) {
            return None;
        }
        let header = 2 * std::mem::size_of::<usize>();
        // SAFETY: the buffer starts with the handle count, a pointer-sized word.
        let count = unsafe { *buffer.as_ptr().cast::<usize>() };
        let size = std::mem::size_of::<HandleEntry>();
        if header + count.checked_mul(size)? > bytes {
            return None;
        }
        // SAFETY: the call wrote `count` entries after the two-word header.
        let entries = unsafe {
            std::slice::from_raw_parts(
                buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(header)
                    .cast::<HandleEntry>(),
                count,
            )
        };
        return Some(entries.to_vec());
    }
}

/// What a handle of another process refers to.
enum Answer {
    Path(PathBuf),
    NotAFile,
    Unreadable,
}

fn final_path(handle: HANDLE, flags: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: the buffer is writable for the length passed.
        let length = unsafe {
            GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, flags)
        } as usize;
        if length == 0 {
            return None;
        }
        if length < buffer.len() {
            return Some(from_wide(&buffer[..length]));
        }
        buffer.resize(length + 1, 0);
    }
}

fn inspect_handle(process: &Owned, handle: usize) -> Answer {
    let mut copy = std::ptr::null_mut();
    // SAFETY: the copy lands in this process and is closed by `Owned`.
    let duplicated = unsafe {
        DuplicateHandle(
            process.0,
            handle as HANDLE,
            GetCurrentProcess(),
            &mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    if !duplicated {
        let error = last_error();
        return if error == ERROR_INVALID_HANDLE || error == ERROR_NOT_SUPPORTED {
            Answer::NotAFile
        } else {
            Answer::Unreadable
        };
    }
    let copy = Owned(copy);
    // SAFETY: the copy is a valid handle.
    if unsafe { GetFileType(copy.0) } != FILE_TYPE_DISK {
        return Answer::NotAFile;
    }
    // Normalizing can fail where the opened name still reads, such as on some network
    // shares or under a folder the user may not traverse.
    match final_path(copy.0, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS)
        .or_else(|| final_path(copy.0, FILE_NAME_OPENED | VOLUME_NAME_DOS))
    {
        Some(path) => Answer::Path(simplify(path)),
        None => Answer::Unreadable,
    }
}

/// How fully the open handles could be read.
#[derive(Default)]
struct HandleScan {
    hits: HashMap<u32, PathBuf>,
    unreadable: bool,
    stalled: bool,
}

/// One handle to look at, holding only the process it belongs to.
struct Job {
    index: usize,
    handle: usize,
    process: Arc<Owned>,
}

const RUNNING: u8 = 0;
const LEFT_BEHIND: u8 = 1;
const FINISHED: u8 = 2;

/// A worker thread's state, shared with the scan that started it.
struct Worker {
    state: AtomicU8,
    current: AtomicUsize,
}

impl Worker {
    /// Called by the scan when the worker hangs: it is counted in [`ABANDONED`] until
    /// it finishes.
    fn leave_behind(&self) {
        ABANDONED.fetch_add(1, Ordering::SeqCst);
        if self
            .state
            .compare_exchange(RUNNING, LEFT_BEHIND, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            ABANDONED.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn finish(&self) {
        if self.state.swap(FINISHED, Ordering::SeqCst) == LEFT_BEHIND {
            ABANDONED.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Looks through the file handles of `processes` for one inside `inside`. A handle that
/// hangs (a synchronous pipe or lock wait with I/O pending can block every query on it)
/// is left to its worker thread and the scan goes on in a new one; the scan is then
/// partial. A worker left behind keeps only the one process handle it is working on.
fn scan_handles(
    processes: Vec<(u32, Arc<Owned>)>,
    file_type: u16,
    table: &[HandleEntry],
    inside: Arc<Inside>,
) -> HandleScan {
    let mut scan = HandleScan::default();
    if ABANDONED.load(Ordering::SeqCst) >= MAX_ABANDONED {
        scan.stalled = true;
        return scan;
    }
    let by_pid: HashMap<usize, Arc<Owned>> = processes
        .into_iter()
        .map(|(pid, process)| (pid as usize, process))
        .collect();
    let (job_sender, job_receiver) = mpsc::channel::<Job>();
    let mut pids = Vec::new();
    for entry in table.iter().filter(|entry| entry.type_index == file_type) {
        if let Some(process) = by_pid.get(&entry.pid) {
            let _ = job_sender.send(Job {
                index: pids.len(),
                handle: entry.handle,
                process: Arc::clone(process),
            });
            pids.push(entry.pid as u32);
        }
    }
    drop(job_sender);
    drop(by_pid);
    let jobs = Arc::new(Mutex::new(job_receiver));
    let (sender, receiver) = mpsc::channel::<(usize, Answer)>();
    let spawn = || {
        let worker = Arc::new(Worker {
            state: AtomicU8::new(RUNNING),
            current: AtomicUsize::new(usize::MAX),
        });
        let jobs = Arc::clone(&jobs);
        let sender = sender.clone();
        let inside = Arc::clone(&inside);
        let own = Arc::clone(&worker);
        std::thread::spawn(move || {
            loop {
                let next = jobs.lock().map(|jobs| jobs.recv());
                let Ok(Ok(job)) = next else {
                    break;
                };
                own.current.store(job.index, Ordering::SeqCst);
                let answer = match inspect_handle(&job.process, job.handle) {
                    Answer::Path(path) if inside.contains(&path) => Answer::Path(path),
                    Answer::Path(_) => Answer::NotAFile,
                    other => other,
                };
                drop(job);
                if sender
                    .send((own.current.load(Ordering::SeqCst), answer))
                    .is_err()
                {
                    break;
                }
            }
            own.finish();
        });
        worker
    };
    let mut done = vec![false; pids.len()];
    let mut remaining = pids.len();
    let mut stalls = 0;
    let mut worker = (remaining > 0).then(spawn);
    while remaining > 0 {
        match receiver.recv_timeout(HANDLE_STALL) {
            Ok((index, answer)) => {
                let late = std::mem::replace(&mut done[index], true);
                if !late {
                    remaining -= 1;
                }
                match answer {
                    Answer::Path(path) => {
                        scan.hits.entry(pids[index]).or_insert(path);
                    }
                    Answer::NotAFile => {}
                    Answer::Unreadable => scan.unreadable = true,
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                scan.stalled = true;
                stalls += 1;
                if let Some(hung) = worker.take() {
                    hung.leave_behind();
                    let index = hung.current.load(Ordering::SeqCst);
                    if let Some(flag) = done.get_mut(index)
                        && !std::mem::replace(flag, true)
                    {
                        remaining -= 1;
                    }
                }
                if stalls >= MAX_STALLS || ABANDONED.load(Ordering::SeqCst) >= MAX_ABANDONED {
                    break;
                }
                if remaining > 0 {
                    worker = Some(spawn());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Jobs never taken would keep their process handles alive in a worker left behind.
    if let Ok(jobs) = jobs.lock() {
        while jobs.try_recv().is_ok() {}
    }
    scan
}

/// The object type index the system gives file objects, read off a handle this process
/// holds.
fn file_type_index(table: &[HandleEntry], own: &std::fs::File) -> Option<u16> {
    let pid = std::process::id() as usize;
    let handle = own.as_raw_handle() as usize;
    table
        .iter()
        .find(|entry| entry.pid == pid && entry.handle == handle)
        .map(|entry| entry.type_index)
}

/// Processes of the current user, other than this one, whose working folder, program
/// file or an open file or folder handle is inside `dir`, sorted by pid. Other users'
/// processes are left out, as on the other systems.
pub fn processes_inside(dir: &Path) -> (Vec<Process>, Support) {
    let access = PROCESS_QUERY_LIMITED_INFORMATION
        | PROCESS_VM_READ
        | PROCESS_DUP_HANDLE
        | PROCESS_SYNCHRONIZE;
    let Some(UserProcesses { opened, skipped }) = user_processes_opened(access) else {
        return (
            Vec::new(),
            Support::Unsupported("the process list could not be read"),
        );
    };
    let inside = Arc::new(Inside {
        dir: dir.to_owned(),
        canonical: super::canonicalize(dir).ok(),
    });
    let mut found = Vec::new();
    let mut unread_folder = false;
    let mut candidates = Vec::new();
    let mut names = HashMap::new();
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
                names.insert(entry.pid, entry.exe);
                candidates.push((entry.pid, Arc::new(process)));
            }
        }
    }
    let probe = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(".");
    let table = handle_table();
    let file_type = match (&probe, &table) {
        (Ok(probe), Some(table)) => file_type_index(table, probe),
        _ => None,
    };
    let scan = match (file_type, &table) {
        (Some(file_type), Some(table)) => Some(scan_handles(candidates, file_type, table, inside)),
        _ => None,
    };
    if let Some(scan) = &scan {
        for (pid, path) in &scan.hits {
            found.push(Process {
                pid: *pid,
                command: names.get(pid).cloned().unwrap_or_default(),
                cwd: path.clone(),
            });
        }
    }
    found.sort_by_key(|process| process.pid);
    let support = if skipped {
        Support::Partial(
            "some of this user's processes run elevated or are protected and could not be \
             inspected; running ForgeBraid as administrator checks them too",
        )
    } else if scan.is_none() {
        Support::Partial("the open files of processes could not be listed on this system")
    } else if scan.as_ref().is_some_and(|scan| scan.stalled) {
        Support::Partial("some open handles did not answer in time and were not checked")
    } else if unread_folder || scan.as_ref().is_some_and(|scan| scan.unreadable) {
        Support::Partial("the working folder or an open file of some processes could not be read")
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
        // Full or Partial depends on the machine (elevated or protected processes, a
        // handle that hangs); the check must have run either way.
        assert!(
            !matches!(support, Support::Unsupported(_)),
            "{support:?} {found:?}"
        );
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
