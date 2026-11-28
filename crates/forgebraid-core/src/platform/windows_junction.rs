//! Windows: directory junctions, which any user may create (symlinks need a privilege
//! or developer mode), used to switch between installed builds.

use std::fs::OpenOptions;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;

const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const HEADER: usize = 8;
const MOUNT_POINT_HEADER: usize = 8;
const MAXIMUM_REPARSE_DATA: usize = 16 * 1024;

fn invalid(message: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message)
}

/// The drive-letter form of an absolute local path, as a junction stores it.
fn local_target(target: &Path) -> std::io::Result<PathBuf> {
    let absolute = std::path::absolute(target)?;
    let simple = super::windows::simplify_verbatim(absolute);
    match simple.components().next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => Ok(simple),
        _ => Err(invalid(format!(
            "{} is not on a local drive, so a junction cannot point at it",
            target.display()
        ))),
    }
}

/// The REPARSE_DATA_BUFFER of a mount point to `target`.
fn mount_point_data(target: &Path) -> std::io::Result<Vec<u8>> {
    let print: Vec<u16> = target.as_os_str().encode_wide().collect();
    let substitute: Vec<u16> = r"\??\"
        .encode_utf16()
        .chain(print.iter().copied())
        .collect();
    let bytes = |units: &[u16]| units.len() * 2;
    let names = bytes(&substitute) + 2 + bytes(&print) + 2;
    let data_length = MOUNT_POINT_HEADER + names;
    if HEADER + data_length > MAXIMUM_REPARSE_DATA {
        return Err(invalid(format!(
            "{} is too long for a junction",
            target.display()
        )));
    }
    let mut data = Vec::with_capacity(HEADER + data_length);
    data.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    data.extend_from_slice(&(data_length as u16).to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    for field in [0, bytes(&substitute), bytes(&substitute) + 2, bytes(&print)] {
        data.extend_from_slice(&(field as u16).to_le_bytes());
    }
    for unit in substitute.iter().chain(&[0]).chain(&print).chain(&[0]) {
        data.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(data)
}

fn set_mount_point(dir: &Path, data: &[u8]) -> std::io::Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let mut returned = 0;
    // SAFETY: the input buffer is a complete reparse data buffer of the length passed.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as HANDLE,
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            data.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    } != 0;
    if ok {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn is_junction(path: &Path) -> std::io::Result<bool> {
    let file = super::windows::open_for_attributes(path, false)?;
    Ok(super::windows::reparse_tag(&file)? == Some(IO_REPARSE_TAG_MOUNT_POINT))
}

/// Points the junction `link` at the folder `target`, creating it when missing. An
/// existing junction is retargeted in place, so `link` never stops existing.
pub fn point_junction(link: &Path, target: &Path) -> std::io::Result<()> {
    let data = mount_point_data(&local_target(target)?)?;
    match is_junction(link) {
        Ok(true) => set_mount_point(link, &data),
        Ok(false) => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} exists and is not a junction", link.display()),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(link)?;
            set_mount_point(link, &data).inspect_err(|_| {
                let _ = std::fs::remove_dir(link);
            })
        }
        Err(error) => Err(error),
    }
}

/// Where the junction `link` points, in drive-letter form.
pub fn read_junction(link: &Path) -> std::io::Result<PathBuf> {
    std::fs::read_link(link).map(super::windows::simplify_verbatim)
}

/// Removes the junction itself, never what it points at.
pub fn remove_junction(link: &Path) -> std::io::Result<()> {
    if !is_junction(link)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a junction", link.display()),
        ));
    }
    std::fs::remove_dir(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junctions_point_retarget_and_go_without_touching_their_target() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let second = root.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        std::fs::write(first.join("a.txt"), "first").unwrap();
        std::fs::write(second.join("a.txt"), "second").unwrap();
        let link = root.path().join("current");

        point_junction(&link, &first).unwrap();
        assert_eq!(read_junction(&link).unwrap(), first);
        assert_eq!(
            std::fs::read_to_string(link.join("a.txt")).unwrap(),
            "first"
        );

        point_junction(&link, &second).unwrap();
        assert_eq!(read_junction(&link).unwrap(), second);
        assert_eq!(
            std::fs::read_to_string(link.join("a.txt")).unwrap(),
            "second"
        );

        remove_junction(&link).unwrap();
        assert!(link.symlink_metadata().is_err());
        assert!(second.join("a.txt").is_file());

        assert!(point_junction(&first, &second).is_err());
        assert!(remove_junction(&first).is_err());
        assert!(first.join("a.txt").is_file());
        assert!(point_junction(&link, Path::new(r"\\server\share\x")).is_err());
        assert!(link.symlink_metadata().is_err());
    }
}
