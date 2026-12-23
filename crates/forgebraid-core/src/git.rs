use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

use crate::config::Config;
use crate::remote::{Ownership, RemoteLocation};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutKind {
    Repository,
    Worktree,
    Submodule,
    Gitfile,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
}

impl Changes {
    pub fn is_clean(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub branch: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub changes: Changes,
}

impl Status {
    pub fn upstream_gone(&self) -> bool {
        self.head.is_some() && self.upstream.is_some() && self.ahead.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Remote {
    pub name: String,
    pub url: String,
    pub location: RemoteLocation,
    pub push_urls: Vec<String>,
    pub push_locations: Vec<RemoteLocation>,
}

impl Remote {
    pub fn locations(&self) -> impl Iterator<Item = &RemoteLocation> {
        std::iter::once(&self.location).chain(&self.push_locations)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitState {
    pub checkout: CheckoutKind,
    pub status: Option<Status>,
    pub remotes: Vec<Remote>,
    pub remotes_known: bool,
    pub errors: Vec<String>,
}

impl GitState {
    pub fn ownership(&self, config: &Config) -> Ownership {
        if !self.remotes_known {
            return Ownership::Work;
        }
        self.remotes
            .iter()
            .flat_map(Remote::locations)
            .map(|location| config.ownership(location))
            .max()
            .unwrap_or(Ownership::Local)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot run git: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("git {args} failed: {stderr}")]
    Failed { args: String, stderr: String },
    #[error("git did not answer within {0} seconds")]
    Timeout(u64),
}

pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

pub fn output_with_timeout(
    command: Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, GitError> {
    output_with_input(command, None, timeout)
}

pub fn output_with_input(
    mut command: Command,
    input: Option<&[u8]>,
    timeout: std::time::Duration,
) -> Result<std::process::Output, GitError> {
    use std::io::{Read, Write};
    use std::process::Stdio;
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let writer = input.zip(child.stdin.take()).map(|(bytes, mut stdin)| {
        let bytes = bytes.to_owned();
        std::thread::spawn(move || stdin.write_all(&bytes))
    });
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let out_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        buffer
    });
    let err_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(GitError::Timeout(timeout.as_secs()));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    // A Git helper can inherit a pipe and keep it open after Git exits.
    while !out_reader.is_finished()
        || !err_reader.is_finished()
        || writer.as_ref().is_some_and(|thread| !thread.is_finished())
    {
        if std::time::Instant::now() >= deadline {
            return Err(GitError::Timeout(timeout.as_secs()));
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if let Some(writer) = writer {
        let result = writer
            .join()
            .map_err(|_| std::io::Error::other("git input worker failed"))?;
        if status.success() {
            result?;
        }
    }
    Ok(std::process::Output {
        status,
        stdout: out_reader.join().unwrap_or_default(),
        stderr: err_reader.join().unwrap_or_default(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Ordinary,
    Renamed,
    Unmerged,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangedFile {
    pub path: String,
    pub original_path: Option<String>,
    #[serde(skip)]
    pub raw_path: PathBuf,
    #[serde(skip)]
    pub raw_original_path: Option<PathBuf>,
    pub staged: char,
    pub unstaged: char,
    pub kind: ChangeKind,
}

pub fn changed_files(dir: &Path) -> Result<Vec<ChangedFile>, GitError> {
    let output = run_bytes(
        dir,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--ignore-submodules=dirty",
            "--untracked-files=all",
        ],
        &[0],
    )?;
    Ok(parse_changed_files(&output))
}

fn raw(bytes: &[u8]) -> PathBuf {
    crate::platform::path_from_bytes(bytes)
}

fn parse_changed_files(output: &[u8]) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut records = output.split(|&byte| byte == 0);
    while let Some(record) = records.next() {
        let kind = match record.first() {
            Some(b'1') => ChangeKind::Ordinary,
            Some(b'2') => ChangeKind::Renamed,
            Some(b'u') => ChangeKind::Unmerged,
            Some(b'?') if record.get(1) == Some(&b' ') => {
                let path = &record[2..];
                files.push(ChangedFile {
                    path: String::from_utf8_lossy(path).into_owned(),
                    original_path: None,
                    raw_path: raw(path),
                    raw_original_path: None,
                    staged: '?',
                    unstaged: '?',
                    kind: ChangeKind::Untracked,
                });
                continue;
            }
            _ => continue,
        };
        let fields = match kind {
            ChangeKind::Ordinary => 8,
            ChangeKind::Renamed => 9,
            _ => 10,
        };
        let mut parts = record.splitn(fields + 1, |&byte| byte == b' ');
        let _ = parts.next();
        let xy = parts.next().unwrap_or(b"..");
        let Some(path) = parts.nth(fields - 2) else {
            continue;
        };
        let original = (kind == ChangeKind::Renamed)
            .then(|| records.next())
            .flatten();
        files.push(ChangedFile {
            path: String::from_utf8_lossy(path).into_owned(),
            original_path: original.map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
            raw_path: raw(path),
            raw_original_path: original.map(raw),
            staged: xy.first().map_or('.', |&byte| char::from(byte)),
            unstaged: xy.get(1).map_or('.', |&byte| char::from(byte)),
            kind,
        });
    }
    files
}

pub fn checkout_kind(dir: &Path) -> Option<CheckoutKind> {
    let dot_git = dir.join(".git");
    let metadata = std::fs::metadata(&dot_git).ok()?;
    if metadata.is_dir() {
        return Some(CheckoutKind::Repository);
    }
    if !metadata.is_file() || metadata.len() > 4096 {
        return Some(CheckoutKind::Gitfile);
    }
    let text = std::fs::read_to_string(&dot_git).unwrap_or_default();
    let Some(target) = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))
        .map(|target| dir.join(target.trim()))
    else {
        return Some(CheckoutKind::Gitfile);
    };
    Some(if target.join("commondir").is_file() {
        CheckoutKind::Worktree
    } else if target
        .components()
        .any(|component| component.as_os_str() == "modules")
    {
        CheckoutKind::Submodule
    } else {
        CheckoutKind::Gitfile
    })
}

pub fn inspect(dir: &Path, checkout: CheckoutKind) -> GitState {
    let mut errors = Vec::new();
    let status = status(dir)
        .map_err(|error| errors.push(error.to_string()))
        .ok();
    let remotes = remotes(dir).map_err(|error| errors.push(error.to_string()));
    GitState {
        checkout,
        status,
        remotes_known: remotes.is_ok(),
        remotes: remotes.unwrap_or_default(),
        errors,
    }
}

pub fn status(dir: &Path) -> Result<Status, GitError> {
    let output = run(
        dir,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--ignore-submodules=dirty",
            "--untracked-files=normal",
        ],
        &[0],
    )?;
    Ok(parse_status(&output))
}

pub fn remotes(dir: &Path) -> Result<Vec<Remote>, GitError> {
    let names = run(dir, &["remote"], &[0])?;
    names
        .lines()
        .filter(|name| !name.is_empty())
        .map(|name| {
            let fetch = urls(dir, name, false)?;
            let push = urls(dir, name, true)?;
            let url = fetch.first().cloned().unwrap_or_default();
            let push_urls: Vec<String> = if push.len() == 1 && push[0] == url {
                Vec::new()
            } else {
                push
            };
            Ok(Remote {
                name: name.to_owned(),
                location: RemoteLocation::parse(&url),
                url: redact_url(&url),
                push_locations: push_urls
                    .iter()
                    .map(|url| RemoteLocation::parse(url))
                    .collect(),
                push_urls: push_urls.iter().map(|url| redact_url(url)).collect(),
            })
        })
        .collect()
}

fn urls(dir: &Path, name: &str, push: bool) -> Result<Vec<String>, GitError> {
    let mut args = vec!["remote", "get-url", "--all"];
    if push {
        args.push("--push");
    }
    args.extend(["--", name]);
    Ok(run(dir, &args, &[0])?.lines().map(str::to_owned).collect())
}

pub use crate::remote::redact_url;

const REPOSITORY_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_QUARANTINE_PATH",
];

pub(crate) fn command(dir: &Path) -> Command {
    let mut command = crate::platform::command("git");
    for name in REPOSITORY_ENV {
        command.env_remove(name);
    }
    command
        .arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    command
}

fn run(dir: &Path, args: &[&str], ok_codes: &[i32]) -> Result<String, GitError> {
    run_bytes(dir, args, ok_codes).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

pub(crate) fn checkout_root(dir: &Path) -> Result<PathBuf, GitError> {
    let bytes = run_bytes(dir, &["rev-parse", "--show-toplevel"], &[0])?;
    Ok(crate::platform::path_from_bytes(
        bytes.strip_suffix(b"\n").unwrap_or(&bytes),
    ))
}

pub(crate) fn run_bytes(dir: &Path, args: &[&str], ok_codes: &[i32]) -> Result<Vec<u8>, GitError> {
    // Reads must not write: --no-optional-locks keeps `git status` from refreshing the
    // index, and fsmonitor is off because it can start a daemon or run a configured hook.
    let mut command = command(dir);
    command
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(args);
    let output = output_with_timeout(command, READ_TIMEOUT)?;
    match output.status.code() {
        Some(code) if ok_codes.contains(&code) => Ok(output.stdout),
        _ => Err(GitError::Failed {
            args: args.join(" "),
            stderr: redact_url(String::from_utf8_lossy(&output.stderr).trim()),
        }),
    }
}

fn parse_status(output: &str) -> Status {
    let mut status = Status::default();
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            parse_header(header, &mut status);
            continue;
        }
        let mut fields = record.splitn(3, ' ');
        match fields.next() {
            Some(kind @ ("1" | "2")) => {
                let xy = fields.next().unwrap_or("..").as_bytes();
                if xy.first().is_some_and(|&x| x != b'.') {
                    status.changes.staged += 1;
                }
                if xy.get(1).is_some_and(|&y| y != b'.') {
                    status.changes.unstaged += 1;
                }
                if kind == "2" {
                    records.next();
                }
            }
            Some("u") => status.changes.conflicted += 1,
            Some("?") => status.changes.untracked += 1,
            _ => {}
        }
    }
    status
}

fn parse_header(header: &str, status: &mut Status) {
    let Some((key, value)) = header.split_once(' ') else {
        return;
    };
    match key {
        "branch.oid" if value != "(initial)" => status.head = Some(value.into()),
        "branch.head" if value != "(detached)" => status.branch = Some(value.into()),
        "branch.upstream" => status.upstream = Some(value.into()),
        "branch.ab" => {
            for part in value.split(' ') {
                if let Some(count) = part.strip_prefix('+') {
                    status.ahead = count.parse().ok();
                } else if let Some(count) = part.strip_prefix('-') {
                    status.behind = count.parse().ok();
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_input_does_not_hide_early_git_errors() {
        let mut command = crate::command("git");
        command.arg("not-a-real-forgebraid-subcommand");
        let output = output_with_input(command, Some(&vec![0; 2_000_000]), READ_TIMEOUT).unwrap();
        assert!(!output.status.success());
        assert!(!output.stderr.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn timeout_covers_pipes_inherited_by_a_helper() {
        let mut command = crate::command("sh");
        command.args(["-c", "sleep 2 & exit 0"]);
        assert!(matches!(
            output_with_timeout(command, std::time::Duration::from_millis(100)),
            Err(GitError::Timeout(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn timeout_also_covers_writing_to_a_full_pipe() {
        let mut command = crate::command("sleep");
        command.arg("10");
        let start = std::time::Instant::now();
        assert!(matches!(
            output_with_input(
                command,
                Some(&vec![0; 2_000_000]),
                std::time::Duration::from_millis(100)
            ),
            Err(GitError::Timeout(_))
        ));
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn parses_status_records() {
        let output = [
            "# branch.oid 1234abcd",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -1",
            "1 M. N... 100644 100644 100644 aaa bbb staged.txt",
            "1 .M N... 100644 100644 100644 aaa bbb changed.txt",
            "2 R. N... 100644 100644 100644 aaa bbb R100 new name.txt",
            "old name.txt",
            "u UU N... 100644 100644 100644 100644 a b c conflict.txt",
            "? new.txt",
            "? another new.txt",
            "",
        ]
        .join("\0");
        let status = parse_status(&output);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.head.as_deref(), Some("1234abcd"));
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.ahead, status.behind), (Some(2), Some(1)));
        assert_eq!(
            status.changes,
            Changes {
                staged: 2,
                unstaged: 1,
                untracked: 2,
                conflicted: 1,
            }
        );
    }

    #[test]
    fn parses_detached_and_initial_heads() {
        let status = parse_status("# branch.oid (initial)\0# branch.head (detached)\0");
        assert_eq!(status.head, None);
        assert_eq!(status.branch, None);
    }

    #[test]
    fn parses_changed_files() {
        let output = [
            "1 M. N... 100644 100644 100644 aaa bbb dir/a file.txt",
            "2 R. N... 100644 100644 100644 aaa bbb R100 new name.txt",
            "old name.txt",
            "u UU N... 100644 100644 100644 100644 a b c conflict.txt",
            "? new.txt",
            "",
        ]
        .join("\0");
        let files = parse_changed_files(output.as_bytes());
        let summary: Vec<_> = files
            .iter()
            .map(|file| {
                (
                    file.path.as_str(),
                    file.original_path.as_deref(),
                    file.staged,
                    file.unstaged,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("dir/a file.txt", None, 'M', '.'),
                ("new name.txt", Some("old name.txt"), 'R', '.'),
                ("conflict.txt", None, 'U', 'U'),
                ("new.txt", None, '?', '?'),
            ]
        );
    }

    #[test]
    fn redacts_credentials() {
        assert_eq!(
            redact_url("https://alice:token@git.example.org/a/b.git"),
            "https://***@git.example.org/a/b.git"
        );
        assert_eq!(
            redact_url("https://ghp_token@github.com/a/b"),
            "https://***@github.com/a/b"
        );
        assert_eq!(
            redact_url("ssh://git@git.example.org:22/a/b"),
            "ssh://git@git.example.org:22/a/b"
        );
        assert_eq!(redact_url("git@github.com:a/b"), "git@github.com:a/b");
    }
}

/// Reverses git's C-style quoting of a path in diff headers (`core.quotePath`):
/// `"a\\303\\251.txt"` becomes `a\u{e9}.txt`. Unquoted text is returned as is.
pub fn unquote_path(text: &str) -> String {
    let Some(inner) = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return text.to_owned();
    };
    let mut bytes = Vec::with_capacity(inner.len());
    let mut chars = inner.bytes().peekable();
    while let Some(byte) = chars.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match chars.next() {
            Some(b'n') => bytes.push(b'\n'),
            Some(b't') => bytes.push(b'\t'),
            Some(b'r') => bytes.push(b'\r'),
            Some(b'a') => bytes.push(7),
            Some(b'b') => bytes.push(8),
            Some(b'f') => bytes.push(12),
            Some(b'v') => bytes.push(11),
            Some(digit @ b'0'..=b'7') => {
                let mut value = u32::from(digit - b'0');
                for _ in 0..2 {
                    match chars.peek() {
                        Some(next @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(next - b'0');
                            chars.next();
                        }
                        _ => break,
                    }
                }
                bytes.push(value as u8);
            }
            Some(other) => bytes.push(other),
            None => bytes.push(b'\\'),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod unquote_tests {
    #[test]
    fn unquotes_git_paths() {
        use super::unquote_path;
        assert_eq!(unquote_path("plain.txt"), "plain.txt");
        assert_eq!(
            unquote_path(r#""b/\321\204\320\260\320\271\320\273.txt""#),
            "b/\u{444}\u{430}\u{439}\u{43b}.txt"
        );
        assert_eq!(
            unquote_path(r#""with\t tab \"q\" \\.bin""#),
            "with\t tab \"q\" \\.bin"
        );
    }
}
