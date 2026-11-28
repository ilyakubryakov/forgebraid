#![allow(dead_code)]

use std::path::{Path, PathBuf};

use forgebraid_core::hub::AgentHomes;
use forgebraid_core::hub::live::split_dev;
use serde_json::{Value, json};

pub struct Fake {
    pub dir: tempfile::TempDir,
}

impl Fake {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub fn root(&self) -> PathBuf {
        forgebraid_core::canonicalize(self.dir.path()).unwrap()
    }

    pub fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    pub fn proc_root(&self) -> PathBuf {
        self.root().join("proc")
    }

    pub fn homes(&self) -> AgentHomes {
        std::fs::create_dir_all(self.proc_root()).unwrap();
        AgentHomes::under(&self.home()).with_proc_root(&self.proc_root())
    }

    pub fn project(&self, relative: &str) -> PathBuf {
        let path = self.root().join("projects").join(relative);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    pub fn process(&self, pid: u32, cmdline: &[&str], cwd: &Path, start_time: u64) {
        let dir = self.proc_root().join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let mut bytes = Vec::new();
        for arg in cmdline {
            bytes.extend_from_slice(arg.as_bytes());
            bytes.push(0);
        }
        std::fs::write(dir.join("cmdline"), bytes).unwrap();
        let mut fields = vec!["S".to_string(), "1".to_string()];
        fields.extend((5..22).map(|_| "0".to_string()));
        fields.push(start_time.to_string());
        fields.push("0".into());
        std::fs::write(
            dir.join("stat"),
            format!("{pid} (agent) {}\n", fields.join(" ")),
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(cwd, dir.join("cwd")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(cwd, dir.join("cwd")).unwrap();
    }

    pub fn restart(&self, pid: u32, cmdline: &[&str], cwd: &Path, start_time: u64) {
        std::fs::remove_dir_all(self.proc_root().join(pid.to_string())).unwrap();
        self.process(pid, cmdline, cwd, start_time);
    }

    pub fn hold_lock(&self, pid: u32, file: &Path) {
        write(file, "");
        let (dev, inode) = forgebraid_core::file_identity(file).unwrap();
        let (major, minor) = split_dev(dev);
        let line =
            format!("1: FLOCK  ADVISORY  WRITE {pid} {major:02x}:{minor:02x}:{inode} 0 EOF\n");
        let locks = self.proc_root().join("locks");
        let mut text = std::fs::read_to_string(&locks).unwrap_or_default();
        text.push_str(&line);
        write(&locks, &text);
    }
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn jsonl(records: &[Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}

pub fn claude_user(session: &str, cwd: &Path, timestamp: &str, text: &str) -> Value {
    json!({
        "type": "user",
        "sessionId": session,
        "uuid": format!("{session}-{timestamp}"),
        "parentUuid": null,
        "timestamp": timestamp,
        "cwd": cwd,
        "gitBranch": "main",
        "version": "1.0.0",
        "entrypoint": "cli",
        "isSidechain": false,
        "message": {"role": "user", "content": text},
    })
}

pub fn is_secret(path: &Path) -> bool {
    let name = path.file_name().unwrap().to_string_lossy();
    [".key", "auth.json", "credentials.json", "environ"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

pub fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                let metadata = entry.metadata().unwrap();
                let bytes = if is_secret(&path) {
                    metadata.len().to_le_bytes().to_vec()
                } else {
                    std::fs::read(&path).unwrap_or_default()
                };
                found.push((path, bytes, metadata.modified().unwrap()));
            }
        }
    }
    found.sort();
    found
}
