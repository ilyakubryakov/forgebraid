//! How a path to a project can be spelled in text, for the systems where that is more
//! than its exact bytes: on Windows (`C:\a`, `c:/a`, `C:\\a` escaped, `/c/a` and
//! `/mnt/c/a`, PowerShell and cmd home variables) and on case-insensitive volumes
//! (default NTFS and APFS). A rewrite keeps how the path was written: its separators,
//! escaping, drive letter case and the unchanged leading names as they were.
//!
//! On Linux the reference search matches text byte for byte and does not use this.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    /// Windows spellings: drive letters, `\` separators, MSYS and WSL forms.
    pub windows: bool,
    /// Names compare case-insensitively, as on the volume holding the path.
    pub fold: bool,
}

impl Style {
    pub fn of(path: &Path) -> Self {
        Self {
            windows: cfg!(windows),
            fold: case_insensitive(path),
        }
    }

    pub fn flexible(self) -> bool {
        self.windows || self.fold
    }
}

/// An absolute path as its drive letter (Windows only) and names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spelled {
    pub drive: Option<char>,
    pub names: Vec<String>,
}

/// `None` for paths without names, not valid UTF-8, or with a root this module does not
/// spell (UNC shares, device paths); those are matched only as written.
pub fn spell(path: &Path) -> Option<Spelled> {
    let mut components = path.components().peekable();
    let drive = match components.peek()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                components.next();
                Some(char::from(letter))
            }
            _ => return None,
        },
        _ => None,
    };
    if components.next()? != Component::RootDir {
        return None;
    }
    let names = names_of(components)?;
    (!names.is_empty()).then_some(Spelled { drive, names })
}

/// The names of a relative path such as the part of a project path under the home.
pub fn relative_names(path: &Path) -> Option<Vec<String>> {
    names_of(path.components())
}

fn names_of<'a>(components: impl Iterator<Item = Component<'a>>) -> Option<Vec<String>> {
    components
        .map(|component| match component {
            Component::Normal(name) => name.to_str().map(str::to_owned),
            _ => None,
        })
        .collect()
}

/// Where a path was found in a text: its root (a drive, an MSYS prefix, a home variable,
/// or nothing before a Unix `/`) and the span of each name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape {
    pub start: usize,
    pub root_end: usize,
    pub names: Vec<(usize, usize)>,
}

impl Shape {
    pub fn end(&self) -> usize {
        self.names.last().map_or(self.root_end, |name| name.1)
    }
}

/// The length of the separator `text` starts with: `/`, and on Windows `\` or the same
/// escaped once or twice (`\\` in JSON and TOML strings, `\\\\` inside those).
pub fn separator(text: &str, style: Style) -> Option<usize> {
    let bytes = text.as_bytes();
    match bytes.first()? {
        b'/' => Some(1),
        b'\\' if style.windows => {
            let run = bytes.iter().take_while(|&&byte| byte == b'\\').count();
            matches!(run, 1 | 2 | 4).then_some(run)
        }
        _ => None,
    }
}

pub fn same_char(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

pub fn same_text(a: &str, b: &str, fold: bool) -> bool {
    if !fold {
        return a == b;
    }
    let (mut a, mut b) = (a.chars(), b.chars());
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if same_char(x, y) => {}
            _ => return false,
        }
    }
}

/// Lower case letter by letter, so that containment agrees with [`same_char`].
pub fn fold_lower(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// The byte length of `name` at the start of `text`, compared as the style says.
fn name_len(text: &str, name: &str, fold: bool) -> Option<usize> {
    if !fold {
        return text.starts_with(name).then_some(name.len());
    }
    let mut found = text.char_indices();
    for expected in name.chars() {
        let (_, character) = found.next()?;
        if !same_char(character, expected) {
            return None;
        }
    }
    Some(found.next().map_or(text.len(), |(index, _)| index))
}

/// Every place `needle` occurs in `text`, letters compared case-insensitively.
pub fn find_folded(text: &str, needle: &str) -> Vec<(usize, usize)> {
    let Some(first) = needle.chars().next() else {
        return Vec::new();
    };
    text.char_indices()
        .filter(|&(_, character)| same_char(character, first))
        .filter_map(|(start, _)| {
            name_len(&text[start..], needle, true).map(|length| (start, start + length))
        })
        .collect()
}

fn names_at(text: &str, at: usize, names: &[String], style: Style) -> Option<Vec<(usize, usize)>> {
    if names.is_empty() {
        return None;
    }
    let mut position = at;
    let mut spans = Vec::with_capacity(names.len());
    for name in names {
        position += separator(&text[position..], style)?;
        let length = name_len(&text[position..], name, style.fold)?;
        spans.push((position, position + length));
        position += length;
    }
    Some(spans)
}

/// The end of the root of an absolute path written at `start`: nothing before the first
/// `/` on Unix; `C:`, or the MSYS, Cygwin and WSL `/c`, `/cygdrive/c` and `/mnt/c`, for
/// a Windows drive. Drive letters compare case-insensitively on every volume.
fn absolute_root(text: &str, start: usize, drive: Option<char>) -> Option<usize> {
    let rest = &text[start..];
    let Some(drive) = drive else {
        return rest.starts_with('/').then_some(start);
    };
    let is_drive = |byte: u8| char::from(byte).eq_ignore_ascii_case(&drive);
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && is_drive(bytes[0]) && bytes[1] == b':' {
        return Some(start + 2);
    }
    if bytes.len() >= 3 && bytes[0] == b'/' && is_drive(bytes[1]) && bytes[2] == b':' {
        return Some(start + 3);
    }
    for lead in ["/mnt/", "/cygdrive/", "/"] {
        if let Some(after) = rest.strip_prefix(lead) {
            let after = after.as_bytes();
            if after.len() >= 2 && is_drive(after[0]) && after[1] == b'/' {
                return Some(start + lead.len() + 1);
            }
        }
    }
    None
}

/// Positions in `text` where an absolute path on `drive` could start.
pub fn absolute_starts(text: &str, drive: Option<char>) -> Vec<usize> {
    let bytes = text.as_bytes();
    (0..bytes.len())
        .filter(|&index| {
            bytes[index] == b'/'
                || (drive.is_some()
                    && bytes[index].is_ascii_alphabetic()
                    && bytes.get(index + 1) == Some(&b':'))
        })
        .collect()
}

pub fn absolute_at(text: &str, start: usize, path: &Spelled, style: Style) -> Option<Shape> {
    let root_end = absolute_root(text, start, path.drive)?;
    let names = names_at(text, root_end, &path.names, style)?;
    Some(Shape {
        start,
        root_end,
        names,
    })
}

const UNIX_HOMES: &[&str] = &["~", "$HOME", "${HOME}", "%h"];
const WINDOWS_HOMES: &[&str] = &[
    "~",
    "$HOME",
    "${HOME}",
    "%USERPROFILE%",
    "$env:USERPROFILE",
    "${env:USERPROFILE}",
];

/// How the home folder is written at the start of a path; on Windows variable names are
/// case-insensitive, as in PowerShell and cmd.
pub fn home_tokens(style: Style) -> &'static [&'static str] {
    if style.windows {
        WINDOWS_HOMES
    } else {
        UNIX_HOMES
    }
}

fn token_len(text: &str, token: &str, style: Style) -> Option<usize> {
    let head = text.get(..token.len())?;
    let same = if style.windows {
        head.eq_ignore_ascii_case(token)
    } else {
        head == token
    };
    same.then_some(token.len())
}

pub fn token_starts(text: &str, token: &str, style: Style) -> Vec<usize> {
    if !style.windows {
        return text.match_indices(token).map(|(start, _)| start).collect();
    }
    text.char_indices()
        .map(|(start, _)| start)
        .filter(|&start| token_len(&text[start..], token, style).is_some())
        .collect()
}

pub fn home_at(
    text: &str,
    start: usize,
    token: &str,
    names: &[String],
    style: Style,
) -> Option<Shape> {
    let root_end = start + token_len(&text[start..], token, style)?;
    let names = names_at(text, root_end, names, style)?;
    Some(Shape {
        start,
        root_end,
        names,
    })
}

/// A rewrite of the path in `text` at `shape`: `text[shape.start..keep]` stays, then
/// `middle`, then `text[tail..]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub keep: usize,
    pub middle: String,
    pub tail: usize,
}

impl Rendered {
    pub fn apply(&self, text: &str, shape: &Shape) -> String {
        format!(
            "{}{}{}",
            &text[shape.start..self.keep],
            self.middle,
            &text[self.tail..]
        )
    }
}

/// `to_names` in place of `from_names` in the path at `shape`. The leading names both
/// share keep their written case; new names use the separator written before the first
/// changed one. `root` replaces the written root when it is `Some`.
pub fn render(
    text: &str,
    shape: &Shape,
    root: Option<&str>,
    from_names: &[String],
    to_names: &[String],
) -> Rendered {
    let shared = if root.is_some() {
        0
    } else {
        from_names
            .iter()
            .zip(to_names)
            .take_while(|(a, b)| a == b)
            .count()
    };
    let at = shared.min(shape.names.len() - 1);
    let separator_start = if at == 0 {
        shape.root_end
    } else {
        shape.names[at - 1].1
    };
    let separator = &text[separator_start..shape.names[at].0];
    let mut middle = root.unwrap_or_default().to_owned();
    for name in &to_names[shared.min(to_names.len())..] {
        middle.push_str(separator);
        middle.push_str(name);
    }
    let keep = match (root, shared) {
        (Some(_), _) => shape.start,
        (None, 0) => shape.root_end,
        (None, shared) => shape.names[shared - 1].1,
    };
    Rendered {
        keep,
        middle,
        tail: shape.end(),
    }
}

/// The written root with `to`'s drive letter in the case the old one was written in,
/// or `None` when the drive stays.
fn new_root(written: &str, from: Option<char>, to: Option<char>) -> Option<String> {
    let (Some(from), Some(to)) = (from, to) else {
        return None;
    };
    if from.eq_ignore_ascii_case(&to) {
        return None;
    }
    let index = written.len() - if written.ends_with(':') { 2 } else { 1 };
    let old = char::from(written.as_bytes()[index]);
    let letter = if old.is_ascii_lowercase() {
        to.to_ascii_lowercase()
    } else {
        to.to_ascii_uppercase()
    };
    let mut root = written.to_owned();
    root.replace_range(index..index + 1, &letter.to_string());
    Some(root)
}

fn ends_cleanly(rest: &str, style: Style) -> bool {
    rest.is_empty() || separator(rest, style).is_some()
}

/// `matched` is an absolute path under one of the `from` paths: the same with that
/// prefix replaced by its `to`.
pub fn rewrite_absolute(
    matched: &str,
    pairs: &[(Spelled, Spelled)],
    style: Style,
) -> Option<String> {
    rewrite_absolute_at(matched, 0, pairs, style)
        .map(|(shape, rendered)| rendered.apply(matched, &shape))
}

fn rewrite_absolute_at(
    text: &str,
    start: usize,
    pairs: &[(Spelled, Spelled)],
    style: Style,
) -> Option<(Shape, Rendered)> {
    pairs.iter().find_map(|(from, to)| {
        let shape = absolute_at(text, start, from, style)?;
        if !ends_cleanly(&text[shape.end()..], style) {
            return None;
        }
        let root = new_root(&text[shape.start..shape.root_end], from.drive, to.drive);
        let rendered = render(text, &shape, root.as_deref(), &from.names, &to.names);
        Some((shape, rendered))
    })
}

/// The project as written under the home, before and after the move; `to` is `Err`
/// with the new absolute path when it leaves the home.
pub struct HomePair {
    pub from: Vec<String>,
    pub to: Result<Vec<String>, Spelled>,
}

pub fn rewrite_home(matched: &str, pairs: &[HomePair], style: Style) -> Option<String> {
    for token in home_tokens(style) {
        let Some(length) = token_len(matched, token, style) else {
            continue;
        };
        for pair in pairs {
            let Some(names) = names_at(matched, length, &pair.from, style) else {
                continue;
            };
            let shape = Shape {
                start: 0,
                root_end: length,
                names,
            };
            if !ends_cleanly(&matched[shape.end()..], style) {
                continue;
            }
            return Some(match &pair.to {
                Ok(to) => render(matched, &shape, None, &pair.from, to).apply(matched, &shape),
                Err(to) => {
                    let separator = &matched[shape.root_end..shape.names[0].0];
                    format!("{}{}", spell_out(to, separator), &matched[shape.end()..])
                }
            });
        }
    }
    None
}

fn spell_out(path: &Spelled, separator: &str) -> String {
    let mut text = path
        .drive
        .map(|drive| format!("{drive}:"))
        .unwrap_or_default();
    for name in &path.names {
        text.push_str(separator);
        text.push_str(name);
    }
    text
}

/// Percent-decoded `text` and, for every decoded byte, where it starts in `text`, plus
/// the end of `text`.
pub fn decode_with_map(text: &str) -> Option<(String, Vec<usize>)> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut map = Vec::with_capacity(bytes.len() + 1);
    let mut index = 0;
    while index < bytes.len() {
        map.push(index);
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    map.push(bytes.len());
    String::from_utf8(decoded)
        .ok()
        .map(|decoded| (decoded, map))
}

/// Where the path starts in a decoded `file://` URL body: after a `localhost` host, and
/// on Windows after the `/` before a drive (`file:///C:/a`).
pub fn url_path_start(decoded: &str, style: Style) -> usize {
    let mut start = 0;
    if decoded
        .get(..9)
        .is_some_and(|host| host.eq_ignore_ascii_case("localhost"))
        && decoded[9..].starts_with('/')
    {
        start = 9;
    }
    let bytes = decoded.as_bytes();
    if style.windows
        && bytes.get(start) == Some(&b'/')
        && bytes.get(start + 1).is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(start + 2) == Some(&b':')
    {
        start += 1;
    }
    start
}

/// Whether the body of a `file://` URL so far is a host and drive letter before a `:`,
/// which ends a run of path characters but continues the URL.
pub fn drive_before_colon(body: &str) -> bool {
    let body = match body.get(..9) {
        Some(host) if host.eq_ignore_ascii_case("localhost") => &body[9..],
        _ => body,
    };
    let body = body.strip_prefix('/').unwrap_or(body);
    body.len() == 1 && body.as_bytes()[0].is_ascii_alphabetic()
}

/// `matched` is a `file://` URL under one of the `from` paths. The unchanged part of
/// the URL stays exactly as written; new names are percent-encoded when the URL was.
pub fn rewrite_file_url(
    matched: &str,
    pairs: &[(Spelled, Spelled)],
    style: Style,
    encode: impl Fn(&str, bool) -> String,
) -> Option<String> {
    let body = matched.strip_prefix("file://")?;
    let (decoded, map) = decode_with_map(body)?;
    let start = url_path_start(&decoded, style);
    let (_, rendered) = rewrite_absolute_at(&decoded, start, pairs, style)?;
    let encoded = body.contains('%');
    Some(format!(
        "file://{}{}{}",
        &body[..map[rendered.keep]],
        encode(&rendered.middle, encoded),
        &body[map[rendered.tail]..]
    ))
}

/// The part of `path` under `prefix`, compared as [`starts_with`] does.
pub fn strip_prefix(path: &Path, prefix: &Path, fold: bool) -> Option<PathBuf> {
    if let Ok(rest) = path.strip_prefix(prefix) {
        return Some(rest.to_owned());
    }
    starts_with(path, prefix, fold).then(|| {
        path.components()
            .skip(prefix.components().count())
            .collect()
    })
}

/// Whether `path` is `prefix` or inside it. Windows drive letters always compare
/// case-insensitively; other names do when `fold` is set.
pub fn starts_with(path: &Path, prefix: &Path, fold: bool) -> bool {
    if path.starts_with(prefix) {
        return true;
    }
    if !fold && !cfg!(windows) {
        return false;
    }
    let mut components = path.components();
    prefix.components().all(|expected| {
        components
            .next()
            .is_some_and(|found| same_component(found, expected, fold))
    })
}

fn same_component(found: Component, expected: Component, fold: bool) -> bool {
    if found == expected {
        return true;
    }
    let (Some(a), Some(b)) = (found.as_os_str().to_str(), expected.as_os_str().to_str()) else {
        return false;
    };
    match (found, expected) {
        (Component::Prefix(_), Component::Prefix(_)) => a.eq_ignore_ascii_case(b),
        (Component::Normal(_), Component::Normal(_)) => same_text(a, b, fold),
        _ => false,
    }
}

#[cfg(test)]
thread_local! {
    /// Lets a test run the case-insensitive code on a case-sensitive volume.
    pub static FORCED_FOLD: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// What a volume does when no name on the way can be tried in the other case.
const DEFAULT_CASE_INSENSITIVE: bool = cfg!(any(windows, target_os = "macos"));

/// Whether names on the volume that holds `path`, or its nearest existing ancestor,
/// compare case-insensitively. Linux volumes are taken as case-sensitive.
pub fn case_insensitive(path: &Path) -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED_FOLD.get() {
        return forced;
    }
    if cfg!(target_os = "linux") {
        return false;
    }
    let Some(existing) = path
        .ancestors()
        .find(|ancestor| ancestor.symlink_metadata().is_ok())
    else {
        return DEFAULT_CASE_INSENSITIVE;
    };
    static PROBED: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let cache = PROBED.get_or_init(Default::default);
    if let Some(&known) = cache.lock().unwrap().get(existing) {
        return known;
    }
    let answer = probe_case(existing);
    cache.lock().unwrap().insert(existing.to_owned(), answer);
    answer
}

/// Looks the nearest name with letters up in the other case, which reads nothing but
/// metadata and writes nothing: the same file found means the folder holding that name
/// ignores case (Windows sets this per folder).
fn probe_case(existing: &Path) -> bool {
    #[cfg(target_os = "macos")]
    if let Some(answer) = volume_case_insensitive(existing) {
        return answer;
    }
    for ancestor in existing.ancestors() {
        let (Some(name), Some(parent)) = (ancestor.file_name(), ancestor.parent()) else {
            continue;
        };
        let Some(name) = name.to_str() else {
            continue;
        };
        let flipped: String = name.chars().map(swap_case).collect();
        if flipped == name {
            continue;
        }
        let Some(original) = crate::platform::file_identity(ancestor) else {
            continue;
        };
        return crate::platform::file_identity(&parent.join(&flipped)) == Some(original);
    }
    DEFAULT_CASE_INSENSITIVE
}

#[cfg(target_os = "macos")]
fn volume_case_insensitive(path: &Path) -> Option<bool> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is a NUL-terminated string that outlives the call.
    match unsafe { libc::pathconf(path.as_ptr(), libc::_PC_CASE_SENSITIVE) } {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

fn swap_case(character: char) -> char {
    fn single(mut mapped: impl Iterator<Item = char>) -> Option<char> {
        let first = mapped.next()?;
        mapped.next().is_none().then_some(first)
    }
    if character.is_lowercase() {
        single(character.to_uppercase()).unwrap_or(character)
    } else if character.is_uppercase() {
        single(character.to_lowercase()).unwrap_or(character)
    } else {
        character
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS: Style = Style {
        windows: true,
        fold: true,
    };
    const MAC: Style = Style {
        windows: false,
        fold: true,
    };

    fn windows(text: &str) -> Spelled {
        let (drive, rest) = text.split_once(':').unwrap();
        Spelled {
            drive: drive.chars().next(),
            names: rest
                .split('\\')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }

    fn unix(text: &str) -> Spelled {
        Spelled {
            drive: None,
            names: text
                .split('/')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }

    fn pair() -> Vec<(Spelled, Spelled)> {
        vec![(
            windows(r"C:\Users\Ann\Projects\personal\Tool"),
            windows(r"C:\Users\Ann\Projects\work\new group\Tool"),
        )]
    }

    #[test]
    fn every_windows_spelling_is_rewritten_in_its_own_style() {
        let cases = [
            (
                r"C:\Users\Ann\Projects\personal\Tool\src",
                r"C:\Users\Ann\Projects\work\new group\Tool\src",
            ),
            (
                "C:/Users/Ann/Projects/personal/Tool",
                "C:/Users/Ann/Projects/work/new group/Tool",
            ),
            (
                r"c:\users\ann\projects\PERSONAL\tool\x",
                r"c:\users\ann\projects\work\new group\Tool\x",
            ),
            (
                r"C:\\Users\\Ann\\Projects\\personal\\Tool\\",
                r"C:\\Users\\Ann\\Projects\\work\\new group\\Tool\\",
            ),
            (
                "/c/Users/Ann/Projects/personal/Tool/a",
                "/c/Users/Ann/Projects/work/new group/Tool/a",
            ),
            (
                "/mnt/c/users/ann/Projects/personal/Tool",
                "/mnt/c/users/ann/Projects/work/new group/Tool",
            ),
            (
                "/c:/Users/Ann/Projects/personal/Tool/a.md",
                "/c:/Users/Ann/Projects/work/new group/Tool/a.md",
            ),
            (
                r"C:\Users\Ann/Projects\personal/Tool",
                r"C:\Users\Ann/Projects\work\new group\Tool",
            ),
        ];
        for (old, new) in cases {
            assert_eq!(
                rewrite_absolute(old, &pair(), WINDOWS).as_deref(),
                Some(new),
                "{old}"
            );
        }
    }

    #[test]
    fn look_alikes_are_not_the_project() {
        for text in [
            r"C:\Users\Ann\Projects\personal\Tool-old",
            r"D:\Users\Ann\Projects\personal\Tool",
            r"C:\Users\Ann\Projects\personal",
            r"C:\\\Users\Ann\Projects\personal\Tool",
            "/d/Users/Ann/Projects/personal/Tool",
        ] {
            let found = absolute_at(text, 0, &pair()[0].0, WINDOWS)
                .filter(|shape| !text[shape.end()..].starts_with('-'));
            assert!(found.is_none(), "{text}");
        }
        let case_sensitive = Style {
            windows: true,
            fold: false,
        };
        assert!(
            absolute_at(
                r"c:\Users\Ann\Projects\personal\Tool",
                0,
                &pair()[0].0,
                case_sensitive
            )
            .is_some()
        );
        assert!(
            absolute_at(
                r"C:\users\Ann\Projects\personal\Tool",
                0,
                &pair()[0].0,
                case_sensitive
            )
            .is_none()
        );
    }

    #[test]
    fn a_new_drive_keeps_the_letter_case() {
        let pairs = vec![(windows(r"C:\a\p"), windows(r"D:\b\p"))];
        assert_eq!(
            rewrite_absolute(r"c:\a\p", &pairs, WINDOWS).as_deref(),
            Some(r"d:\b\p")
        );
        assert_eq!(
            rewrite_absolute("/mnt/c/a/p/x", &pairs, WINDOWS).as_deref(),
            Some("/mnt/d/b/p/x")
        );
    }

    #[test]
    fn home_variables_keep_their_spelling() {
        let pairs = [HomePair {
            from: vec!["Projects".into(), "personal".into(), "Tool".into()],
            to: Ok(vec!["Projects".into(), "work".into(), "Tool".into()]),
        }];
        for (old, new) in [
            (r"~\Projects\personal\Tool\a", r"~\Projects\work\Tool\a"),
            (
                r"%userprofile%\projects\personal\tool",
                r"%userprofile%\projects\work\Tool",
            ),
            (
                r"$env:USERPROFILE\Projects\personal\Tool",
                r"$env:USERPROFILE\Projects\work\Tool",
            ),
            (
                "${env:USERPROFILE}/Projects/personal/Tool",
                "${env:USERPROFILE}/Projects/work/Tool",
            ),
        ] {
            assert_eq!(
                rewrite_home(old, &pairs, WINDOWS).as_deref(),
                Some(new),
                "{old}"
            );
        }
        let away = [HomePair {
            from: pairs[0].from.clone(),
            to: Err(windows(r"D:\elsewhere\Tool")),
        }];
        assert_eq!(
            rewrite_home(r"~\\Projects\\personal\\Tool\\x", &away, WINDOWS).as_deref(),
            Some(r"D:\\elsewhere\\Tool\\x")
        );
    }

    #[test]
    fn file_urls_keep_their_encoding() {
        let encode = |text: &str, encoded: bool| {
            if encoded {
                text.replace(' ', "%20").replace(':', "%3A")
            } else {
                text.replace(' ', "%20")
            }
        };
        for (old, new) in [
            (
                "file:///C:/Users/Ann/Projects/personal/Tool/a.md",
                "file:///C:/Users/Ann/Projects/work/new%20group/Tool/a.md",
            ),
            (
                "file:///c%3A/Users/Ann/Projects/personal/Tool",
                "file:///c%3A/Users/Ann/Projects/work/new%20group/Tool",
            ),
            (
                "file://localhost/C:/Users/Ann/Projects/personal/Tool",
                "file://localhost/C:/Users/Ann/Projects/work/new%20group/Tool",
            ),
        ] {
            assert_eq!(
                rewrite_file_url(old, &pair(), WINDOWS, encode).as_deref(),
                Some(new),
                "{old}"
            );
        }
    }

    #[test]
    fn case_insensitive_unix_paths() {
        let pairs = vec![(unix("/Users/ann/Tool"), unix("/Users/ann/work/Tool"))];
        assert_eq!(
            rewrite_absolute("/users/ANN/tool/x", &pairs, MAC).as_deref(),
            Some("/users/ANN/work/Tool/x")
        );
        assert_eq!(rewrite_absolute(r"C:\Users\ann\Tool", &pairs, MAC), None);
        assert_eq!(find_folded("a TOOL b tool", "tool"), [(2, 6), (9, 13)]);
        assert!(same_text("ПРОЕКТ", "проект", true));
        assert!(!same_text("ПРОЕКТ", "проект", false));
    }

    #[test]
    fn separators() {
        assert_eq!(separator(r"\\x", WINDOWS), Some(2));
        assert_eq!(separator(r"\\\x", WINDOWS), None);
        assert_eq!(separator(r"\x", MAC), None);
        assert_eq!(separator("/x", MAC), Some(1));
    }

    #[test]
    fn decoding_keeps_offsets() {
        let (decoded, map) = decode_with_map("a%20b%D0%BF").unwrap();
        assert_eq!(decoded, "a bп");
        assert_eq!(map, [0, 1, 4, 5, 8, 11]);
        assert!(drive_before_colon("/C"));
        assert!(drive_before_colon("localhost/c"));
        assert!(!drive_before_colon("/ab"));
    }
}
