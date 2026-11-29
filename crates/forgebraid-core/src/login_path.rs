//! Applications started from the Finder or the Dock on macOS get launchd's minimal
//! `PATH`, without the folders where git, the agents, kitty and cargo live. The login
//! shell knows the user's real `PATH`; it is read once and merged into this process,
//! so every child process sees it.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MARKER: &[u8] = b"\0forgebraid-path\0";
const TIMEOUT: Duration = Duration::from_secs(5);
const LAUNCHD_PATH: &[&str] = &["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// Merges the login shell's `PATH` into this process on macOS; does nothing elsewhere
/// or when the shell cannot be read.
///
/// # Safety
///
/// Changes the environment of this process: call it before any other thread exists.
pub unsafe fn import() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(shell) = login_shell() else { return };
    let Some(login) = read_path(&shell, TIMEOUT) else {
        return;
    };
    let current = std::env::var_os("PATH").unwrap_or_default();
    let merged = merge(&current, &login);
    if merged != current {
        // SAFETY: the caller guarantees no other thread reads or writes the environment.
        unsafe { std::env::set_var("PATH", merged) };
    }
}

fn login_shell() -> Option<PathBuf> {
    std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .map(PathBuf::from)
        .or_else(account_shell)
        .filter(|shell| crate::hub::launch::usable_shell(shell))
}

/// Runs `shell -l -c` printing `PATH` after a marker, so whatever the profile scripts
/// print first is skipped. Its output is never logged.
pub(crate) fn read_path(shell: &Path, timeout: Duration) -> Option<OsString> {
    let mut command = std::process::Command::new(shell);
    command
        .arg("-l")
        .arg("-c")
        .arg(r#"printf '\0forgebraid-path\0%s\0' "$PATH""#);
    let output = run(command, timeout)?;
    if !output.status.success() {
        return None;
    }
    let start = output
        .stdout
        .windows(MARKER.len())
        .position(|window| window == MARKER)?
        + MARKER.len();
    let rest = &output.stdout[start..];
    let path = &rest[..rest.iter().position(|&byte| byte == 0)?];
    (!path.is_empty()).then(|| os_string(path.to_vec()))
}

#[cfg(unix)]
fn os_string(bytes: Vec<u8>) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes)
}

#[cfg(not(unix))]
fn os_string(bytes: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

/// The shell in the user database, for a session without `SHELL`.
#[cfg(unix)]
fn account_shell() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: getpwuid returns a pointer into static storage or null; it is read at once,
    // before anything else in this process can call it again.
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() || (*entry).pw_shell.is_null() {
            return None;
        }
        let shell = std::ffi::CStr::from_ptr((*entry).pw_shell);
        Some(PathBuf::from(OsStr::from_bytes(shell.to_bytes())))
    }
}

#[cfg(not(unix))]
fn account_shell() -> Option<PathBuf> {
    None
}

#[cfg(unix)]
fn run(command: std::process::Command, timeout: Duration) -> Option<std::process::Output> {
    crate::platform::run_killable(command, timeout)
        .ok()
        .flatten()
}

#[cfg(not(unix))]
fn run(_command: std::process::Command, _timeout: Duration) -> Option<std::process::Output> {
    None
}

/// A `PATH` started from a terminal or a script keeps its order, and the login entries it
/// lacks follow it. launchd's minimal `PATH` would hide the user's tools behind the
/// system ones, so then the login `PATH` comes first.
pub(crate) fn merge(current: &OsStr, login: &OsStr) -> OsString {
    let current: Vec<PathBuf> = std::env::split_paths(current)
        .filter(|entry| !entry.as_os_str().is_empty())
        .collect();
    let login: Vec<PathBuf> = std::env::split_paths(login)
        .filter(|entry| !entry.as_os_str().is_empty())
        .collect();
    let minimal = current
        .iter()
        .all(|entry| LAUNCHD_PATH.iter().any(|system| entry == Path::new(system)));
    let (first, second) = if minimal {
        (login, current)
    } else {
        (current, login)
    };
    let mut merged: Vec<PathBuf> = Vec::with_capacity(first.len() + second.len());
    for entry in first.into_iter().chain(second) {
        if !merged.contains(&entry) {
            merged.push(entry);
        }
    }
    std::env::join_paths(merged).unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_minimal_path_takes_the_login_path_first() {
        let merged = merge(
            OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin"),
            OsStr::new("/opt/homebrew/bin:/usr/bin:/bin:/Users/a/.cargo/bin"),
        );
        assert_eq!(
            merged,
            "/opt/homebrew/bin:/usr/bin:/bin:/Users/a/.cargo/bin:/usr/sbin:/sbin"
        );
        let from_terminal = merge(
            OsStr::new("/nix/dev/bin:/usr/bin"),
            OsStr::new("/opt/homebrew/bin:/usr/bin"),
        );
        assert_eq!(from_terminal, "/nix/dev/bin:/usr/bin:/opt/homebrew/bin");
        assert_eq!(merge(OsStr::new(""), OsStr::new("/a::/b")), "/a:/b");
    }

    fn fake_shell(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let shell = dir.join("fake-shell");
        std::fs::write(&shell, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        shell
    }

    #[test]
    fn reads_the_path_after_the_profile_noise() {
        let dir = tempfile::tempdir().unwrap();
        let args = dir.path().join("args");
        let shell = fake_shell(
            dir.path(),
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\necho 'Welcome back'\nPATH='/opt/tools/bin:/with space/bin'\nshift 2\neval \"$1\"",
                args.display()
            ),
        );
        // Another test thread forking while the script was being written keeps its write
        // handle open for a moment, and starting it then fails with "text file busy".
        let path = (0..40).find_map(|_| {
            let path = read_path(&shell, Duration::from_secs(10));
            if path.is_none() {
                std::thread::sleep(Duration::from_millis(50));
            }
            path
        });
        assert_eq!(path, Some(OsString::from("/opt/tools/bin:/with space/bin")));
        let seen = std::fs::read_to_string(&args).unwrap();
        assert!(seen.starts_with("-l\n-c\n"), "{seen}");
    }

    #[test]
    fn failures_and_hangs_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let failing = fake_shell(dir.path(), "echo nothing\nexit 1");
        assert_eq!(read_path(&failing, Duration::from_secs(10)), None);
        let silent = dir.path().join("silent");
        std::fs::create_dir(&silent).unwrap();
        let quiet = fake_shell(&silent, "echo no marker");
        assert_eq!(read_path(&quiet, Duration::from_secs(10)), None);
        let hanging = dir.path().join("hanging");
        std::fs::create_dir(&hanging).unwrap();
        let hangs = fake_shell(&hanging, "sleep 30");
        let started = std::time::Instant::now();
        assert_eq!(read_path(&hangs, Duration::from_millis(300)), None);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(read_path(&dir.path().join("missing"), TIMEOUT), None);
    }
}
