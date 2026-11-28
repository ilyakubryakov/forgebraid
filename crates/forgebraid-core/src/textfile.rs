use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::atomic::{self, WriteError};
use crate::lossy;

/// Files larger than this open in the external editor instead.
pub const MAX_SIZE: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineEnding {
    Lf,
    CrLf,
}

/// A text file opened for editing. `text` always uses `\n`; the original line ending
/// is restored on save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TextFile {
    /// The path the user asked for, which may be a symlink.
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    /// The file that is read and replaced.
    #[serde(serialize_with = "lossy::path")]
    pub target: PathBuf,
    pub text: String,
    pub line_ending: LineEnding,
    pub read_only: bool,
    #[serde(skip)]
    digest: [u8; 32],
    #[serde(skip)]
    existed: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum TextError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0} is not a regular file")]
    NotAFile(PathBuf),
    #[error("{path} is {size} bytes; files over 2 MiB open in the external editor")]
    TooLarge { path: PathBuf, size: u64 },
    #[error("{0} is not UTF-8 text")]
    NotText(PathBuf),
    #[error("{0} mixes CRLF and LF line endings; edit it in the external editor")]
    MixedLineEndings(PathBuf),
    #[error("{0} was changed on disk since it was opened")]
    Changed(PathBuf),
    #[error("cannot save {path}: {message}")]
    NotWritable { path: PathBuf, message: String },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl TextFile {
    pub fn is_modified(&self, text: &str) -> bool {
        self.text != text
    }
}

/// Opens a text file for the built-in editor. A path that does not exist yet opens
/// empty and is created on save.
pub fn open(path: &Path) -> Result<TextFile, TextError> {
    let read = |source| TextError::Read {
        path: path.to_owned(),
        source,
    };
    let target = match crate::platform::canonicalize(path) {
        Ok(real) => real,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if path.symlink_metadata().is_ok() {
                return Err(read(error));
            }
            let path = std::path::absolute(path).map_err(read)?;
            return Ok(TextFile {
                path: path.clone(),
                target: path,
                text: String::new(),
                line_ending: LineEnding::Lf,
                read_only: false,
                digest: Sha256::digest(b"").into(),
                existed: false,
            });
        }
        Err(error) => return Err(read(error)),
    };
    let metadata = std::fs::metadata(&target).map_err(read)?;
    if !metadata.is_file() {
        return Err(TextError::NotAFile(path.to_owned()));
    }
    if metadata.len() > MAX_SIZE {
        return Err(TextError::TooLarge {
            path: path.to_owned(),
            size: metadata.len(),
        });
    }
    let bytes = atomic::read_regular_limited(&target, MAX_SIZE).map_err(|error| {
        if error.kind() == std::io::ErrorKind::FileTooLarge {
            TextError::TooLarge {
                path: path.to_owned(),
                size: MAX_SIZE + 1,
            }
        } else {
            read(error)
        }
    })?;
    if bytes.contains(&0) {
        return Err(TextError::NotText(path.to_owned()));
    }
    let raw = String::from_utf8(bytes).map_err(|_| TextError::NotText(path.to_owned()))?;
    let crlf = raw.matches("\r\n").count();
    let line_ending = match (crlf, raw.matches('\n').count()) {
        (0, _) => LineEnding::Lf,
        (crlf, lines) if crlf == lines => LineEnding::CrLf,
        _ => return Err(TextError::MixedLineEndings(path.to_owned())),
    };
    let text = match line_ending {
        LineEnding::CrLf => raw.replace("\r\n", "\n"),
        LineEnding::Lf => raw.clone(),
    };
    Ok(TextFile {
        path: path.to_owned(),
        read_only: atomic::check_replaceable(&target).is_err(),
        target,
        text,
        line_ending,
        digest: Sha256::digest(raw.as_bytes()).into(),
        existed: true,
    })
}

/// Saves `text` over the file that was opened, refusing if it changed on disk since.
/// Returns the file as it is now, ready for the next save.
pub fn save(file: &TextFile, text: &str) -> Result<TextFile, TextError> {
    let parent = file
        .target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = |source| TextError::Write {
        path: file.path.clone(),
        source,
    };
    let _lock = atomic::DirLock::take(parent).map_err(write)?;
    let current = match std::fs::symlink_metadata(&file.target) {
        Ok(_) => {
            atomic::check_replaceable(&file.target).map_err(|message| TextError::NotWritable {
                path: file.path.clone(),
                message,
            })?;
            Some(
                atomic::read_regular_limited(&file.target, MAX_SIZE).map_err(|source| {
                    if source.kind() == std::io::ErrorKind::FileTooLarge {
                        return TextError::Changed(file.path.clone());
                    }
                    TextError::Read {
                        path: file.path.clone(),
                        source,
                    }
                })?,
            )
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(TextError::Read {
                path: file.path.clone(),
                source,
            });
        }
    };
    let unchanged = match &current {
        Some(bytes) => file.existed && <[u8; 32]>::from(Sha256::digest(bytes)) == file.digest,
        None => !file.existed,
    };
    if !unchanged {
        return Err(TextError::Changed(file.path.clone()));
    }
    if text.len() as u64 > MAX_SIZE {
        return Err(TextError::TooLarge {
            path: file.path.clone(),
            size: text.len() as u64,
        });
    }
    let raw = match file.line_ending {
        LineEnding::CrLf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        LineEnding::Lf => text.to_owned(),
    };
    atomic::write_atomically(
        &file.target,
        raw.as_bytes(),
        current.as_deref(),
        Some(&file.path),
    )
    .map_err(|error| match error {
        WriteError::Changed => TextError::Changed(file.path.clone()),
        WriteError::Io(source) => write(source),
    })?;
    Ok(TextFile {
        path: file.path.clone(),
        target: file.target.clone(),
        text: text.replace("\r\n", "\n"),
        line_ending: file.line_ending,
        read_only: false,
        digest: Sha256::digest(raw.as_bytes()).into(),
        existed: true,
    })
}

/// Keeps the user's version of `file` when a save conflicts, without touching the
/// newer file: a new private file (mode 0600, folder 0700) in `folder`, named after
/// the original with a timestamp. It is kept outside the project so it cannot be
/// committed or read by others, whatever the original's ignore rules and mode were.
pub fn save_copy(file: &TextFile, text: &str, folder: &Path) -> Result<PathBuf, TextError> {
    use std::io::Write;
    let write = |path: &Path, source| TextError::Write {
        path: path.to_owned(),
        source,
    };
    crate::platform::create_private_dir_all(folder).map_err(|source| write(folder, source))?;
    let name = file
        .target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let raw = match file.line_ending {
        LineEnding::CrLf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        LineEnding::Lf => text.to_owned(),
    };
    for attempt in 1..1000 {
        let copy = folder.join(format!("{stamp}-{attempt}-{name}"));
        let created = crate::platform::create_new_private(&copy);
        match created {
            Ok(mut out) => {
                out.write_all(raw.as_bytes())
                    .and_then(|()| out.sync_all())
                    .map_err(|source| write(&copy, source))?;
                return Ok(copy);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(write(&copy, source)),
        }
    }
    Err(write(
        folder,
        std::io::Error::from(std::io::ErrorKind::AlreadyExists),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_round_trip_and_keep_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AGENTS.md");
        std::fs::write(&path, "# A\r\nline\r\n").unwrap();
        let file = open(&path).unwrap();
        assert_eq!(file.text, "# A\nline\n");
        assert_eq!(file.line_ending, LineEnding::CrLf);
        assert!(!file.read_only);
        let saved = save(&file, "# A\nline\nmore\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# A\r\nline\r\nmore\r\n"
        );
        let again = save(&saved, "x\n").unwrap();
        assert_eq!(again.text, "x\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x\r\n");
    }

    #[test]
    fn a_change_on_disk_blocks_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        std::fs::write(&path, "one\n").unwrap();
        let file = open(&path).unwrap();
        std::fs::write(&path, "two\n").unwrap();
        assert!(matches!(save(&file, "mine\n"), Err(TextError::Changed(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two\n");

        let fresh = dir.path().join("new.md");
        let file = open(&fresh).unwrap();
        std::fs::write(&fresh, "created meanwhile").unwrap();
        assert!(matches!(save(&file, "mine"), Err(TextError::Changed(_))));
        std::fs::remove_file(&fresh).unwrap();
        save(&file, "mine").unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "mine");
    }

    #[test]
    fn symlinks_are_edited_at_their_target() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.md");
        let link = dir.path().join("CLAUDE.md");
        std::fs::write(&real, "a\n").unwrap();
        crate::platform::symlink(&real, &link).unwrap();
        let file = open(&link).unwrap();
        save(&file, "b\n").unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "b\n");
    }

    #[test]
    fn binary_large_and_special_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("a.bin");
        std::fs::write(&binary, b"\x00\x01").unwrap();
        assert!(matches!(open(&binary), Err(TextError::NotText(_))));
        let latin = dir.path().join("latin.txt");
        std::fs::write(&latin, b"caf\xe9").unwrap();
        assert!(matches!(open(&latin), Err(TextError::NotText(_))));
        let large = dir.path().join("large.txt");
        std::fs::write(&large, vec![b'a'; MAX_SIZE as usize + 1]).unwrap();
        assert!(matches!(open(&large), Err(TextError::TooLarge { .. })));
        assert!(matches!(open(dir.path()), Err(TextError::NotAFile(_))));
    }

    #[test]
    fn a_read_only_file_opens_read_only_and_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locked.md");
        std::fs::write(&path, "a\n").unwrap();
        let set_read_only = |read_only: bool| {
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(read_only);
            std::fs::set_permissions(&path, permissions).unwrap();
        };
        set_read_only(true);
        let file = open(&path).unwrap();
        // SAFETY: geteuid has no preconditions and cannot fail.
        #[cfg(unix)]
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        assert!(file.read_only);
        assert!(matches!(
            save(&file, "b\n"),
            Err(TextError::NotWritable { .. })
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\n");
        set_read_only(false);
    }

    #[test]
    fn mixed_endings_hard_links_and_removed_links_are_not_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let mixed = dir.path().join("mixed.md");
        std::fs::write(&mixed, "a\r\nb\n").unwrap();
        assert!(matches!(open(&mixed), Err(TextError::MixedLineEndings(_))));

        let shared = dir.path().join("shared.md");
        std::fs::write(&shared, "x\n").unwrap();
        std::fs::hard_link(&shared, dir.path().join("other-name.md")).unwrap();
        let file = open(&shared).unwrap();
        assert!(file.read_only);
        assert!(matches!(
            save(&file, "y\n"),
            Err(TextError::NotWritable { .. })
        ));

        let target = dir.path().join("target.md");
        let link = dir.path().join("CLAUDE.md");
        std::fs::write(&target, "t\n").unwrap();
        crate::platform::symlink(&target, &link).unwrap();
        let file = open(&link).unwrap();
        std::fs::remove_file(&link).unwrap();
        assert!(matches!(save(&file, "mine\n"), Err(TextError::Changed(_))));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "t\n");
    }

    #[test]
    fn a_conflicting_version_is_kept_as_a_private_copy_outside_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "one\r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let file = open(&path).unwrap();
        std::fs::write(&path, "theirs\r\n").unwrap();
        assert!(matches!(save(&file, "mine\n"), Err(TextError::Changed(_))));
        let conflicts = dir.path().join("state/conflicts");
        let copy = save_copy(&file, "mine\n", &conflicts).unwrap();
        assert!(copy.starts_with(&conflicts));
        assert!(
            copy.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("-.env")
        );
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "mine\r\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&copy), 0o600);
            assert_eq!(mode(&conflicts), 0o700);
        }
        let second = save_copy(&file, "again\n", &conflicts).unwrap();
        assert_ne!(second, copy);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs\r\n");
    }

    #[test]
    fn oversized_text_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        std::fs::write(&path, "a").unwrap();
        let file = open(&path).unwrap();
        let huge = "a".repeat(MAX_SIZE as usize + 1);
        assert!(matches!(
            save(&file, &huge),
            Err(TextError::TooLarge { .. })
        ));
    }
}
