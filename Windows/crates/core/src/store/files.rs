//! File helpers: atomic writes and recognising the live database behind another name.

use std::fs;
use std::path::{Path, PathBuf};

use crate::models::new_id;

/// A hidden sibling of `path` for writing before an atomic rename.
pub(crate) fn temporary_sibling(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    parent.join(format!(".{name}.{}.tmp", new_id()))
}

/// `Data.write(to:options: .atomic)`: write a sibling, then rename it over the destination.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let temporary = temporary_sibling(path);
    let result = fs::write(&temporary, data).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// `standardizedFileURL.resolvingSymlinksInPath().path`: the canonical path of what exists, with a
/// missing final component appended. Compared case-insensitively on Windows, as NTFS names are.
pub(crate) fn resolved_path(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let resolved = fs::canonicalize(&absolute).ok().or_else(|| {
        let parent = fs::canonicalize(absolute.parent()?).ok()?;
        Some(parent.join(absolute.file_name()?))
    });
    let text = resolved.unwrap_or(absolute).to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// The volume and file index (device and inode): equal for hard links to one file.
#[cfg(windows)]
pub(crate) fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation: FileTime,
        last_access: FileTime,
        last_write: FileTime,
        volume_serial_number: u32,
        size_high: u32,
        size_low: u32,
        number_of_links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(
            file: *mut std::ffi::c_void,
            information: *mut ByHandleFileInformation,
        ) -> i32;
    }

    // std opens with read, write and delete sharing, so this coexists with SQLite's own handle.
    let file = fs::File::open(path).ok()?;
    let mut information = ByHandleFileInformation::default();
    // SAFETY: the handle is open for the duration of the call and `information` is a writable
    // BY_HANDLE_FILE_INFORMATION with the Win32 layout.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) };
    (ok != 0).then(|| {
        (
            u64::from(information.volume_serial_number),
            (u64::from(information.index_high) << 32) | u64::from(information.index_low),
        )
    })
}

#[cfg(unix)]
pub(crate) fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.dev(), metadata.ino()))
}

#[cfg(not(any(windows, unix)))]
pub(crate) fn file_identity(_path: &Path) -> Option<(u64, u64)> {
    None
}
