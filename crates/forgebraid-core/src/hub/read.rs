use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

const SECRET_SUFFIXES: &[&str] = &[".key", "auth.json", "credentials.json", "environ"];

pub fn is_secret(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.file_name().is_some_and(|name| {
        let name = name.as_bytes();
        SECRET_SUFFIXES
            .iter()
            .any(|suffix| name.ends_with(suffix.as_bytes()))
    })
}

pub fn openable(path: &Path) -> Option<PathBuf> {
    if is_secret(path) {
        return None;
    }
    let real = std::fs::canonicalize(path).ok()?;
    if is_secret(&real) || real.starts_with("/proc") {
        return None;
    }
    Some(real)
}

pub fn open(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let refused = || io::Error::new(io::ErrorKind::PermissionDenied, "refused to read this file");
    let real = openable(path).ok_or_else(refused)?;
    if !std::fs::symlink_metadata(&real)?.is_file() {
        return Err(refused());
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&real)?;
    if !file.metadata()?.is_file() {
        return Err(refused());
    }
    Ok(file)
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
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for name in ["auth.json", "a.credentials.json", "1.abc.key", "environ"] {
            std::fs::write(root.join(name), "secret").unwrap();
            assert!(open(&root.join(name)).is_err(), "{name}");
            let link = root.join(format!("{name}.md"));
            std::os::unix::fs::symlink(root.join(name), &link).unwrap();
            assert!(capped_text(&link, 100).is_none(), "{name}");
        }
        std::fs::write(root.join("plain.md"), "fine").unwrap();
        assert_eq!(capped_text(&root.join("plain.md"), 100).unwrap(), "fine");
        assert!(openable(Path::new("/proc/self/status")).is_none());
        assert!(open(&root).is_err());
    }

    #[test]
    fn summary_collapses_and_caps() {
        assert_eq!(summary("a\n  b", 10), "a b");
        assert_eq!(summary("abcdef", 3), "abc...");
    }
}
