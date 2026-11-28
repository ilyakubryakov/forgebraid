use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const PROJECT: &str = "личное/проект ✓";

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    target: PathBuf,
    config: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = forgebraid_core::canonicalize(dir.path()).unwrap();
        let home = base.join("home");
        let root = home.join("Projects");
        let target = root.join(PROJECT);
        std::fs::create_dir_all(&target).unwrap();
        let config = base.join("config.toml");
        std::fs::write(&config, "reference_roots = []\n").unwrap();
        Self {
            _dir: dir,
            home,
            root,
            target,
            config,
        }
    }

    fn abs(&self) -> String {
        self.target.to_str().unwrap().to_owned()
    }

    fn write(&self, relative: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn run(&self, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_fbraid"))
            .arg("--config")
            .arg(&self.config)
            .arg("refs")
            .arg(&self.target)
            .arg("--root")
            .arg(&self.root)
            .args(extra)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", "/nonexistent")
            .output()
            .expect("fbraid runs")
    }

    fn json(&self, extra: &[&str]) -> Value {
        let mut args = vec!["--json"];
        args.extend_from_slice(extra);
        serde_json::from_str(&stdout(&self.run(&args))).expect("valid JSON")
    }
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn references(report: &Value) -> &Vec<Value> {
    report["references"].as_array().unwrap()
}

fn in_file<'a>(report: &'a Value, file: &Path) -> Vec<&'a Value> {
    references(report)
        .iter()
        .filter(|reference| reference["file"] == file.to_str().unwrap())
        .collect()
}

fn summary(found: &[&Value]) -> Vec<(u64, u64, String, String)> {
    found
        .iter()
        .map(|reference| {
            (
                reference["line"].as_u64().unwrap(),
                reference["column"].as_u64().unwrap(),
                reference["form"].as_str().unwrap().to_owned(),
                reference["matched"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
#[cfg_attr(windows, ignore = "Windows path forms in references are phase b4")]
fn finds_every_form_of_a_unicode_path() {
    let fixture = Fixture::new();
    let abs = fixture.abs();
    let notes = fixture.write(
        "other/notes.md",
        format!(
            "abs {abs}/src/main.rs.\n\
             home ~/Projects/{PROJECT}/README.md\n\
             url file://{abs}/README.md\n\
             md [readme]({abs}/README.md) and [rel](../{PROJECT}/docs/a.md)\n\
             root {PROJECT}/Cargo.toml, quoted \"{abs}\"\n\
             not {abs}-old nor {abs}.bak nor ../{PROJECT}x\n"
        ),
    );
    let report = fixture.json(&[]);
    let found = in_file(&report, &notes);
    let abs_chars = abs.chars().count() as u64;
    let file_url = format!("file://{abs}/README.md");
    let md_rel_column = 1 + format!("md [readme]({abs}/README.md) and [rel](")
        .chars()
        .count() as u64;
    assert_eq!(
        summary(&found),
        [
            (1, 5, "absolute".into(), format!("{abs}/src/main.rs")),
            (
                2,
                6,
                "home".into(),
                format!("~/Projects/{PROJECT}/README.md")
            ),
            (3, 12, "absolute".into(), format!("{abs}/README.md")),
            (4, 13, "absolute".into(), format!("{abs}/README.md")),
            (
                4,
                md_rel_column,
                "relative".into(),
                format!("../{PROJECT}/docs/a.md")
            ),
            (
                5,
                6,
                "root_relative".into(),
                format!("{PROJECT}/Cargo.toml")
            ),
            (
                5,
                6 + 1 + format!("{PROJECT}/Cargo.toml, quoted ").chars().count() as u64,
                "absolute".into(),
                abs.clone()
            ),
        ],
        "line 3 is {file_url}, path is {abs_chars} chars"
    );
    for reference in &found {
        assert_eq!(reference["kind"], "text");
        assert!(
            reference["resolves_to"].as_str().unwrap().starts_with(&abs),
            "{reference}"
        );
    }
    assert_eq!(found[4]["resolves_to"], format!("{abs}/docs/a.md"));
}

#[test]
#[cfg_attr(windows, ignore = "Windows path forms in references are phase b4")]
fn references_inside_the_project_are_excluded_unless_asked() {
    let fixture = Fixture::new();
    let abs = fixture.abs();
    let inside = fixture.write(&format!("{PROJECT}/CLAUDE.md"), format!("cd {abs}\n"));
    let outside = fixture.write("other/a.md", format!("see {abs}\n"));

    let report = fixture.json(&[]);
    assert!(in_file(&report, &inside).is_empty(), "{report:#}");
    assert_eq!(in_file(&report, &outside).len(), 1);

    let report = fixture.json(&["--inside"]);
    let found = in_file(&report, &inside);
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["kind"], "inside");

    let table = fixture.run(&["--inside"]);
    let text = stdout(&table);
    assert!(text.contains("[inside]"), "{text}");
}

#[test]
#[cfg_attr(windows, ignore = "Windows path forms in references are phase b4")]
fn history_files_are_marked() {
    let fixture = Fixture::new();
    let abs = fixture.abs();
    let session = fixture.write(
        "agent/sessions/one.jsonl",
        format!("{{\"cwd\":\"{abs}\"}}\n"),
    );
    let log = fixture.write("agent/run.log", format!("started in {abs}\n"));
    let config = fixture.write("agent/config.toml", format!("[projects.\"{abs}\"]\n"));

    let report = fixture.json(&[]);
    assert_eq!(in_file(&report, &session)[0]["kind"], "history");
    assert_eq!(in_file(&report, &log)[0]["kind"], "history");
    assert_eq!(in_file(&report, &config)[0]["kind"], "text");

    let text = stdout(&fixture.run(&[]));
    let session_line = text
        .lines()
        .find(|line| line.contains("one.jsonl"))
        .unwrap();
    assert!(session_line.contains("[history]"), "{session_line}");
    assert!(
        !text
            .lines()
            .find(|line| line.contains("config.toml"))
            .unwrap()
            .contains("[history]")
    );
}

#[test]
#[cfg_attr(windows, ignore = "Windows path forms in references are phase b4")]
fn binary_files_and_skipped_directories_are_not_searched() {
    let fixture = Fixture::new();
    let abs = fixture.abs();
    let mut binary = format!("{abs}\n").into_bytes();
    binary.extend_from_slice(b"\0\x01\x02");
    let blob = fixture.write("other/blob.bin", &binary);
    fixture.write("other/node_modules/pkg/a.md", format!("{abs}\n"));
    fixture.write("other/.git/config", format!("{abs}\n"));
    fixture.write("other/target/debug/x.d", format!("{abs}\n"));
    let text = fixture.write("other/a.md", format!("{abs}\n"));

    let report = fixture.json(&[]);
    assert!(in_file(&report, &blob).is_empty());
    let files: Vec<&str> = references(&report)
        .iter()
        .map(|reference| reference["file"].as_str().unwrap())
        .collect();
    assert_eq!(files, [text.to_str().unwrap()]);
    assert_eq!(report["files_scanned"], 2);
}

#[test]
#[cfg_attr(windows, ignore = "Windows path forms in references are phase b4")]
fn json_is_valid_with_odd_content_and_text_goes_to_stdout_only() {
    let fixture = Fixture::new();
    let abs = fixture.abs();
    let mut bytes = format!("tab\t\"quote\" \\ back {abs} \u{1b}[31m\n").into_bytes();
    bytes.extend_from_slice(b"bad \xff utf8 ");
    bytes.extend_from_slice(format!("{abs}\n").as_bytes());
    let odd = fixture.write("other/odd.txt", &bytes);

    let report = fixture.json(&[]);
    for key in ["references", "unreadable", "files_scanned"] {
        assert!(!report[key].is_null(), "{key} missing");
    }
    let found = in_file(&report, &odd);
    assert_eq!(found.len(), 2, "{report:#}");
    for reference in &found {
        for key in [
            "file",
            "line",
            "column",
            "matched",
            "resolves_to",
            "form",
            "kind",
            "excerpt",
        ] {
            assert!(!reference[key].is_null(), "{key} missing in {reference}");
        }
    }
    assert_eq!(found[1]["line"], 2);
    assert_eq!(found[1]["column"], 12);

    let output = fixture.run(&["--json"]);
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn missing_project_fails() {
    let fixture = Fixture::new();
    let output = Command::new(env!("CARGO_BIN_EXE_fbraid"))
        .arg("--config")
        .arg(&fixture.config)
        .args(["refs", "--json", "--root"])
        .arg(&fixture.root)
        .arg(fixture.root.join("nope"))
        .env("HOME", &fixture.home)
        .env("USERPROFILE", &fixture.home)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("nope"));
}

#[test]
fn absolute_path_inside_a_longer_path_is_not_a_reference() {
    let fixture = Fixture::new();
    let abs = fixture.abs();
    let backup = fixture.write("other/backup.md", format!("mirror /mnt/backup{abs}/src\n"));
    let report = fixture.json(&[]);
    assert!(in_file(&report, &backup).is_empty(), "{report:#}");
}

#[test]
#[cfg_attr(windows, ignore = "Windows path forms in references are phase b4")]
fn percent_encoded_file_url_is_found() {
    let fixture = Fixture::new();
    let encoded: String = fixture
        .abs()
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect();
    let link = fixture.write(
        "other/link.html",
        format!("<a href=\"file://{encoded}/README.md\">x</a>\n"),
    );
    let report = fixture.json(&[]);
    assert_eq!(in_file(&report, &link).len(), 1, "{report:#}");
}

#[cfg(unix)]
#[test]
fn symlinked_roots_and_files_are_searched() {
    let fixture = Fixture::new();
    let abs = fixture.abs();
    let dotfiles = fixture.home.join("dotfiles");
    std::fs::create_dir_all(&dotfiles).unwrap();
    std::fs::write(dotfiles.join("zshrc"), format!("hash -d tool={abs}\n")).unwrap();
    std::fs::write(dotfiles.join("app.toml"), format!("path = \"{abs}\"\n")).unwrap();
    let config_dir = fixture.home.join(".config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::os::unix::fs::symlink(dotfiles.join("app.toml"), config_dir.join("app.toml")).unwrap();
    let zshrc = fixture.home.join(".zshrc");
    std::os::unix::fs::symlink(dotfiles.join("zshrc"), &zshrc).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_fbraid"))
        .arg("--config")
        .arg(&fixture.config)
        .args(["refs", "--json", "--root"])
        .arg(&fixture.root)
        .arg("--extra")
        .arg(&zshrc)
        .arg("--extra")
        .arg(&config_dir)
        .arg(&fixture.target)
        .env("HOME", &fixture.home)
        .env("USERPROFILE", &fixture.home)
        .output()
        .unwrap();
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(references(&report).len(), 2, "{report:#}");
}
