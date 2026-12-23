use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::{Fleet, Result, SUPPORTED, UNSUPPORTED, execute};

pub const REVISION: &str = "7212412a7867f9f89d5d99bba5fa95a98b102120";
const CONTENT: &str = "dccbbd0e9a9ed18225d2e15e248b33d09cc43e7809733b8cad55264e4fa5b07c";
const TOOLS: [&str; 7] = [
    "agent-console",
    "agent",
    "agent-task",
    "agent-budget",
    "agent-ledger",
    "agent-review",
    "fleet-search",
];

fn managed() -> Option<PathBuf> {
    Some(
        crate::Config::data_dir()?
            .join("fleetwright")
            .join(REVISION),
    )
}

fn runtime(root: &Path) -> Option<Fleet> {
    let root = root.canonicalize().ok()?;
    (root.join("lib/fleetwright/roles.py").is_file()
        && TOOLS
            .iter()
            .all(|tool| executable(&root.join("bin").join(tool))))
    .then_some(Fleet { root })
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub fn detect() -> Option<Fleet> {
    if !SUPPORTED {
        return None;
    }
    if let Some(root) = std::env::var_os("FLEETWRIGHT_DIR").map(PathBuf::from)
        && root.is_absolute()
        && let Some(fleet) = runtime(&root)
    {
        return Some(fleet);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| {
            let binary = dir.join("agent-console").canonicalize().ok()?;
            runtime(binary.parent()?.parent()?)
        })
        .or_else(|| runtime(&managed()?))
}

pub fn install() -> Result<Fleet> {
    if !SUPPORTED {
        return Err(UNSUPPORTED.into());
    }
    if let Some(fleet) = detect() {
        return Ok(fleet);
    }
    let dest = managed()
        .filter(|path| path.is_absolute())
        .ok_or("Cannot find an absolute application data directory.")?;
    let owner = env!("CARGO_PKG_REPOSITORY")
        .strip_suffix("/forgebraid")
        .filter(|url| url.starts_with("https://github.com/"))
        .ok_or("Invalid upstream repository.")?;
    let url = format!("{owner}/fleetwright.git");
    let mut python = crate::command("python3");
    python.args([
        "-I",
        "-B",
        "-c",
        r#"
import curses, sqlite3, sys, tomllib
if sys.version_info < (3, 11): raise SystemExit(1)
sqlite3.connect(":memory:").execute("CREATE VIRTUAL TABLE probe USING fts5(text)")
"#,
    ]);
    execute(python, 10)
        .map_err(|_| "Install Python 3.11+ with SQLite FTS5 and curses, then retry.")?;
    stage(&dest, &url, REVISION, CONTENT)
}

fn stage(dest: &Path, url: &str, revision: &str, expected: &str) -> Result<Fleet> {
    let parent = dest
        .parent()
        .ok_or("Missing Fleetwright install directory.")?;
    crate::platform::create_private_dir_all(parent).map_err(|e| e.to_string())?;
    if dest.symlink_metadata().is_ok() {
        return Err(format!(
            "An incomplete installation already exists at {}. Move it aside and retry.",
            dest.display()
        ));
    }
    let temp = tempfile::Builder::new()
        .prefix("install-")
        .tempdir_in(parent)
        .map_err(|e| e.to_string())?;
    let git = |args: &[&str]| {
        let mut cmd = crate::command("git");
        cmd.current_dir(temp.path())
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "submodule.recurse=false",
            ])
            .args(args);
        execute(cmd, 120)
    };
    git(&["init", "--quiet", "--template=", "."])?;
    git(&[
        "fetch",
        "--quiet",
        "--depth=1",
        "--no-tags",
        "--no-recurse-submodules",
        url,
        revision,
    ])?;
    if git(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"])? != revision {
        return Err("Fleetwright revision verification failed.".into());
    }
    git(&["checkout", "--quiet", "--detach", revision])?;
    fs::remove_dir_all(temp.path().join(".git")).map_err(|e| e.to_string())?;
    if fingerprint(temp.path())? != expected {
        return Err("Fleetwright content verification failed.".into());
    }
    runtime(temp.path()).ok_or("Incomplete Fleetwright runtime.")?;
    fs::rename(temp.path(), dest).map_err(|e| format!("Cannot publish Fleetwright: {e}"))?;
    Ok(Fleet {
        root: dest.to_path_buf(),
    })
}

fn fingerprint(root: &Path) -> Result<String> {
    let mut paths = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let ty = entry.file_type().map_err(|e| e.to_string())?;
            if ty.is_dir() {
                dirs.push(entry.path());
            } else if ty.is_file() {
                paths.push(entry.path());
            } else {
                return Err("Unexpected link or device in Fleetwright download.".into());
            }
        }
    }
    paths.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    let mut hash = Sha256::new();
    for path in paths {
        let relative = path.strip_prefix(root).map_err(|e| e.to_string())?;
        hash.update(relative.as_os_str().as_encoded_bytes());
        hash.update([0]);
        let mut file = fs::File::open(&path).map_err(|e| e.to_string())?;
        let mut content = Sha256::new();
        let mut bytes = [0; 16384];
        loop {
            let n = std::io::Read::read(&mut file, &mut bytes).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            content.update(&bytes[..n]);
        }
        hash.update(content.finalize());
    }
    Ok(super::hex(&hash.finalize()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn install_is_atomic_verified_and_never_replaces_files() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("upstream");
        fs::create_dir_all(source.join("lib/fleetwright")).unwrap();
        fs::create_dir_all(source.join("bin")).unwrap();
        fs::write(source.join("lib/fleetwright/roles.py"), "").unwrap();
        for tool in TOOLS {
            let path = source.join("bin").join(tool);
            fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let digest = fingerprint(&source).unwrap();
        let git = |args: &[&str]| {
            let mut cmd = crate::command("git");
            cmd.current_dir(&source)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "user.name=Tester",
                    "-c",
                    "user.email=test@example.com",
                ])
                .args(args);
            execute(cmd, 10).unwrap()
        };
        git(&["init", "--template="]);
        git(&["add", "."]);
        git(&["commit", "-m", "fixture"]);
        let id = git(&["rev-parse", "HEAD"]);
        let dest = tmp.path().join("data/runtime");
        let url = source.to_str().unwrap();
        assert!(
            stage(&dest, url, &id, "bad")
                .unwrap_err()
                .contains("verification")
        );
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 0);
        stage(&dest, url, &id, &digest).unwrap();
        assert_eq!(fingerprint(&dest).unwrap(), digest);
        fs::write(dest.join("keep"), "existing").unwrap();
        assert!(stage(&dest, url, &id, &digest).is_err());
        assert!(dest.join("keep").exists());
    }
}
