use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::platform::{self, OpenedFile};

const SECRET_SUFFIXES: &[&str] = &[
    ".key",
    ".pem",
    ".p12",
    ".pfx",
    ".env",
    ".kdbx",
    "auth.json",
    "credentials.json",
    "credentials",
    "environ",
];
const SECRET_PREFIXES: &[&str] = &[".env.", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];
const SECRET_NAMES: &[&str] = &[".netrc", ".pgpass", ".git-credentials", ".npmrc", ".pypirc"];
const SECRET_DIRS: &[&str] = &[".ssh", ".gnupg", ".aws", ".password-store"];
const DOCUMENT_EXTENSIONS: &[&str] = &["md", "mdc"];
const SENSITIVE_WORDS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "credential",
    "apikey",
    "api-key",
    "api_key",
    "private",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Data,
    Document,
}

/// Names are compared without ASCII case: Windows and macOS file systems usually
/// ignore it, so `.SSH` there is the `.ssh` folder.
pub fn is_secret(path: &Path) -> bool {
    let in_secret_dir = path.components().any(|component| {
        let name = platform::os_str_bytes(component.as_os_str());
        SECRET_DIRS
            .iter()
            .any(|dir| name.eq_ignore_ascii_case(dir.as_bytes()))
    });
    in_secret_dir
        || path.file_name().is_some_and(|name| {
            let name = platform::os_str_bytes(name).to_ascii_lowercase();
            let name = name.as_slice();
            SECRET_NAMES.iter().any(|secret| name == secret.as_bytes())
                || SECRET_PREFIXES
                    .iter()
                    .any(|prefix| name.starts_with(prefix.as_bytes()))
                || SECRET_SUFFIXES
                    .iter()
                    .any(|suffix| name.ends_with(suffix.as_bytes()))
        })
}

pub fn is_document(path: &Path) -> bool {
    let named_like_document = path.file_name().is_some_and(|name| {
        !platform::os_str_bytes(name).starts_with(b".")
            && Path::new(name)
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    DOCUMENT_EXTENSIONS
                        .iter()
                        .any(|allowed| extension.eq_ignore_ascii_case(allowed))
                })
    });
    named_like_document && !is_secret(path)
}

fn allowed(kind: Kind, path: &Path) -> bool {
    match kind {
        Kind::Data => !is_secret(path),
        Kind::Document => is_document(path),
    }
}

fn openable(kind: Kind, path: &Path) -> Option<PathBuf> {
    // Resolving the path opens it on Windows, so devices, pipes and streams, named
    // directly or through a link, are refused before that.
    if is_secret(path) || platform::is_pseudo_path(path) || !platform::resolves_to_files(path) {
        return None;
    }
    let real = crate::platform::canonicalize(path).ok()?;
    if !allowed(kind, &real) || platform::is_pseudo_path(&real) {
        return None;
    }
    if kind == Kind::Document && !trusted_link_target(path, &real) {
        return None;
    }
    Some(real)
}

// A symlinked instruction file may point anywhere; follow it only to a file with the same
// name or to a document whose name does not suggest it holds a secret.
fn trusted_link_target(path: &Path, real: &Path) -> bool {
    let given = path
        .parent()
        .and_then(|parent| crate::platform::canonicalize(parent).ok())
        .zip(path.file_name())
        .map(|(parent, name)| parent.join(name));
    if given.as_deref() == Some(real) {
        return true;
    }
    if path.file_name() == real.file_name() {
        return true;
    }
    let name = real
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    !SENSITIVE_WORDS.iter().any(|word| name.contains(word))
}

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "refused to read this file")
}

pub fn open(path: &Path) -> io::Result<File> {
    open_as(Kind::Data, path)
}

pub fn open_document(path: &Path) -> io::Result<File> {
    open_as(Kind::Document, path)
}

fn open_as(kind: Kind, path: &Path) -> io::Result<File> {
    let real = openable(kind, path).ok_or_else(refused)?;
    if !std::fs::symlink_metadata(&real)?.is_file() {
        return Err(refused());
    }
    let file = platform::open_nofollow(&real)?;
    verify_opened(kind, &file)?;
    Ok(file)
}

fn verify_opened(kind: Kind, file: &File) -> io::Result<()> {
    if !file.metadata()?.is_file() {
        return Err(refused());
    }
    verify_descriptor(kind, file)
}

fn verify_descriptor(kind: Kind, file: &File) -> io::Result<()> {
    match platform::check_descriptor(file)? {
        OpenedFile::Path(opened) if opened.is_absolute() && allowed(kind, &opened) => Ok(()),
        OpenedFile::Path(_) | OpenedFile::Refused => Err(refused()),
        OpenedFile::Unknown => Ok(()),
    }
}

pub fn document_text(path: &Path, cap: u64) -> Option<String> {
    let bytes = capped_from(open_document(path).ok()?, cap).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn capped(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
    capped_from(open(path)?, cap)
}

pub fn capped_from<R: Read>(reader: R, cap: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(cap).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn capped_text(path: &Path, cap: u64) -> Option<String> {
    capped(path, cap)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

pub fn capped_json(path: &Path, cap: u64) -> Option<Value> {
    let bytes = capped(path, cap).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub struct HeadTail {
    pub head: Vec<u8>,
    pub tail: Option<Vec<u8>>,
}

pub fn head_tail<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    head_cap: u64,
    tail_cap: u64,
) -> io::Result<HeadTail> {
    if len <= head_cap + tail_cap {
        let mut head = Vec::new();
        reader.take(len).read_to_end(&mut head)?;
        return Ok(HeadTail { head, tail: None });
    }
    let mut head = Vec::new();
    reader.by_ref().take(head_cap).read_to_end(&mut head)?;
    let keep = head
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |index| index + 1);
    head.truncate(keep);
    reader.seek(SeekFrom::Start(len - tail_cap))?;
    let mut tail = Vec::new();
    reader.take(tail_cap).read_to_end(&mut tail)?;
    let start = tail
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(tail.len(), |index| index + 1);
    tail.drain(..start);
    Ok(HeadTail {
        head,
        tail: Some(tail),
    })
}

pub fn json_lines(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
    bytes.split(|&byte| byte == b'\n').filter_map(parse_line)
}

pub fn parse_line(line: &[u8]) -> Option<Value> {
    let line = line.trim_ascii();
    if line.is_empty() {
        return None;
    }
    match serde_json::from_slice(line) {
        Ok(value) => Some(value),
        Err(_) => serde_json::from_str(&String::from_utf8_lossy(line)).ok(),
    }
}

pub fn for_each_line<R: Read>(
    reader: R,
    cap: u64,
    mut visit: impl FnMut(Value) -> bool,
) -> io::Result<()> {
    let mut reader = BufReader::new(reader.take(cap));
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if let Some(value) = parse_line(&line)
            && !visit(value)
        {
            return Ok(());
        }
    }
}

pub fn summary(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut cut: String = collapsed.chars().take(max_chars).collect();
    cut.push_str("...");
    cut
}

pub fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn head_and_tail_drop_partial_lines() {
        let text = b"aaaa\nbbbb\ncccc\ndddd\neeee\n".to_vec();
        let len = text.len() as u64;
        let parts = head_tail(&mut Cursor::new(text), len, 7, 7).unwrap();
        assert_eq!(parts.head, b"aaaa\n");
        assert_eq!(parts.tail.unwrap(), b"eeee\n");
    }

    #[test]
    fn small_input_is_read_whole() {
        let text = b"a\nb".to_vec();
        let parts = head_tail(&mut Cursor::new(text), 3, 7, 7).unwrap();
        assert_eq!(parts.head, b"a\nb");
        assert!(parts.tail.is_none());
    }

    #[test]
    fn lines_split_on_newline_only_and_skip_garbage() {
        let bytes = "{\"a\":\"x\u{2028}y\"}\nnot json\n{\"b\":1}\n{\"c\":".as_bytes();
        let values: Vec<Value> = json_lines(bytes).collect();
        assert_eq!(values.len(), 2);
        assert_eq!(values[0]["a"], "x\u{2028}y");
    }

    #[test]
    fn invalid_utf8_inside_a_string_is_replaced() {
        let mut bytes = b"{\"a\":\"x".to_vec();
        bytes.push(0xff);
        bytes.extend_from_slice(b"y\"}\n");
        let values: Vec<Value> = json_lines(&bytes).collect();
        assert_eq!(values[0]["a"], "x\u{fffd}y");
    }

    #[test]
    fn secrets_are_refused_by_name_and_by_link_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        for name in ["auth.json", "a.credentials.json", "1.abc.key", "environ"] {
            std::fs::write(root.join(name), "secret").unwrap();
            assert!(open(&root.join(name)).is_err(), "{name}");
            let link = root.join(format!("{name}.md"));
            crate::platform::symlink(root.join(name), &link).unwrap();
            assert!(capped_text(&link, 100).is_none(), "{name}");
        }
        std::fs::write(root.join("plain.md"), "fine").unwrap();
        assert_eq!(capped_text(&root.join("plain.md"), 100).unwrap(), "fine");
        assert!(openable(Kind::Data, Path::new("/proc/self/status")).is_none());
        assert!(open(&root).is_err());
    }

    #[test]
    fn documents_must_look_like_documents_at_the_final_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        for name in [
            ".env",
            "prod.env",
            ".env.local",
            "server.pem",
            "id_ed25519",
            "notes",
        ] {
            std::fs::write(root.join(name), "API_TOKEN=s3cret").unwrap();
            let link = root.join(format!("CLAUDE-{name}.md"));
            crate::platform::symlink(root.join(name), &link).unwrap();
            assert!(document_text(&link, 100).is_none(), "{name}");
        }
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        std::fs::write(root.join(".ssh/notes.md"), "secret").unwrap();
        assert!(document_text(&root.join(".ssh/notes.md"), 100).is_none());
        std::fs::write(root.join(".hidden.md"), "x").unwrap();
        assert!(document_text(&root.join(".hidden.md"), 100).is_none());
        for name in ["AGENTS.md", "rule.mdc", "notes.MD"] {
            std::fs::write(root.join(name), "fine").unwrap();
            assert_eq!(document_text(&root.join(name), 100).unwrap(), "fine");
        }
        for target in ["deploy-token.txt", "deploy-token.md", "notes.txt"] {
            std::fs::write(root.join(target), "s3cret").unwrap();
            let link = root.join(format!("link-{target}-CLAUDE.md"));
            crate::platform::symlink(root.join(target), &link).unwrap();
            assert!(document_text(&link, 100).is_none(), "{target}");
        }
        std::fs::create_dir_all(root.join("shared")).unwrap();
        std::fs::write(root.join("shared/CLAUDE.md"), "shared rules").unwrap();
        crate::platform::symlink(root.join("shared/CLAUDE.md"), root.join("CLAUDE.md")).unwrap();
        assert_eq!(
            document_text(&root.join("CLAUDE.md"), 100).unwrap(),
            "shared rules"
        );
        std::fs::write(root.join("data.json"), "{}").unwrap();
        assert!(document_text(&root.join("data.json"), 100).is_none());
        assert_eq!(capped_text(&root.join("data.json"), 100).unwrap(), "{}");
    }

    #[test]
    fn secret_names_match_whatever_their_case() {
        for path in [
            "/p/.SSH/notes.md",
            "/p/.Aws/config.md",
            "/p/CREDENTIALS.JSON",
            "/p/Server.PEM",
            "/p/ID_RSA",
            "/p/.NETRC",
            "/p/.Env.local",
        ] {
            assert!(is_secret(Path::new(path)), "{path}");
        }
        assert!(!is_secret(Path::new("/p/Notes.md")));
    }

    #[cfg(windows)]
    #[test]
    fn streams_volumes_and_links_to_pipes_are_refused_before_resolving() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("credentials.json"), "secret").unwrap();
        std::fs::write(root.join("credentials.json:notes.md"), "secret").unwrap();
        assert!(document_text(&root.join("credentials.json:notes.md"), 100).is_none());
        std::fs::write(root.join("plain.md"), "fine").unwrap();
        std::fs::write(root.join("plain.md:hidden"), "stream").unwrap();
        assert!(capped_text(&root.join("plain.md:hidden"), 100).is_none());
        assert_eq!(document_text(&root.join("plain.md"), 100).unwrap(), "fine");
        assert!(
            openable(
                Kind::Data,
                Path::new(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}")
            )
            .is_none()
        );
        let link = root.join("pipe.md");
        std::os::windows::fs::symlink_file(r"\\localhost\pipe\forgebraid-test", &link).unwrap();
        assert!(openable(Kind::Document, &link).is_none());
        std::fs::create_dir(root.join(".SSH")).unwrap();
        std::fs::write(root.join(".SSH").join("notes.md"), "secret").unwrap();
        assert!(document_text(&root.join(".ssh").join("notes.md"), 100).is_none());
    }

    #[test]
    fn opened_descriptors_are_checked_after_open() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let pseudo = if cfg!(target_os = "linux") {
            "/proc/self/status"
        } else if cfg!(windows) {
            "NUL"
        } else {
            "/dev/null"
        };
        let pseudo = File::open(pseudo).unwrap();
        assert!(verify_opened(Kind::Data, &pseudo).is_err());
        let env = root.join(".env");
        std::fs::write(&env, "API_TOKEN=s3cret").unwrap();
        let file = File::open(&env).unwrap();
        assert!(verify_opened(Kind::Data, &file).is_err());
        let notes = root.join("notes.md");
        std::fs::write(&notes, "x").unwrap();
        let file = File::open(&notes).unwrap();
        assert!(verify_opened(Kind::Document, &file).is_ok());
        std::fs::rename(&notes, root.join("notes.json")).unwrap();
        assert!(verify_opened(Kind::Document, &file).is_err());
        assert!(verify_opened(Kind::Data, &file).is_ok());
    }

    #[test]
    fn summary_collapses_and_caps() {
        assert_eq!(summary("a\n  b", 10), "a b");
        assert_eq!(summary("abcdef", 3), "abc...");
    }
}
