//! File handling shared by the stores and the sync folder: whole-file atomic writes, bounded reads,
//! and the download placeholders that cloud folders leave in place of files they have not fetched.
//!
//! On the Mac, iCloud Drive shows a file it has not downloaded as a hidden `.name.icloud` stub. On
//! Windows, OneDrive and iCloud for Windows use Cloud Files placeholders instead: the file is listed
//! under its own name but carries `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` (or the older
//! `FILE_ATTRIBUTE_OFFLINE`), and reading it blocks until it has downloaded. A sync pass never reads
//! one: it counts it as waiting, asks for it in the background, and reads it on a later pass.

use std::collections::HashSet;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use stillleaf_core::SwiftDate;

/// True for a file a cloud folder has not downloaded to this device yet.
#[cfg(windows)]
pub(crate) fn is_cloud_placeholder(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    !metadata.is_dir()
        && metadata.file_attributes()
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
}

/// Other platforms have no attribute-based placeholders; the Mac's `.icloud` stubs are names.
#[cfg(not(windows))]
pub(crate) fn is_cloud_placeholder(_metadata: &Metadata) -> bool {
    false
}

/// True when `path` is a file that has not been downloaded yet. Reading attributes does not
/// download it.
pub(crate) fn is_placeholder_path(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| is_cloud_placeholder(&m))
}

/// The Mac's `.name.icloud` stub for `path`. A folder shared with a Mac through some other syncing
/// can carry these too; they are never real data.
pub(crate) fn icloud_stub(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.icloud"))
}

static REQUESTED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// Asks the folder's syncing for a file, without waiting (`startDownloadingUbiquitousItem`). On
/// Windows, reading a placeholder makes the cloud client download it, so a background thread reads
/// it through once; one request per file is in flight at a time. Elsewhere this does nothing.
pub(crate) fn request_download(path: &Path) {
    if !cfg!(windows) {
        return;
    }
    let path = path.to_path_buf();
    {
        let mut guard = REQUESTED.lock().unwrap_or_else(|p| p.into_inner());
        if !guard.get_or_insert_with(HashSet::new).insert(path.clone()) {
            return;
        }
    }
    let spawned = std::thread::Builder::new()
        .name("stillleaf-sync-download".into())
        .spawn({
            let path = path.clone();
            move || {
                if let Ok(mut file) = File::open(&path) {
                    let _ = io::copy(&mut file, &mut io::sink());
                }
                let mut guard = REQUESTED.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(set) = guard.as_mut() {
                    set.remove(&path);
                }
            }
        });
    if spawned.is_err() {
        let mut guard = REQUESTED.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(set) = guard.as_mut() {
            set.remove(&path);
        }
    }
}

/// Reads a regular file of at most `limit` bytes. Symbolic links and placeholders are refused.
pub(crate) fn read_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || is_cloud_placeholder(&metadata) || metadata.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a readable regular file within the size limit",
        ));
    }
    let mut data = Vec::with_capacity(metadata.len() as usize);
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file grew past the size limit",
        ));
    }
    Ok(data)
}

/// Reads a file this device wrote itself, to compare before rewriting it. A placeholder is not
/// read (that would wait for its download); it simply counts as different.
pub(crate) fn read_own(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || is_cloud_placeholder(&metadata) {
        return None;
    }
    fs::read(path).ok()
}

/// Writes `data` whole: to a hidden `.tmp` file beside `path` that sync clients do not upload,
/// flushed, then renamed over `path` (`Data.write(to:options: .atomic)`).
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?
        .to_string_lossy()
        .into_owned();
    let temporary = path.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        rename_retrying(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Writes `data` unless the file already holds exactly that, so the folder's syncing has nothing to
/// upload for an unchanged file.
pub(crate) fn write_if_changed(path: &Path, data: &[u8]) -> io::Result<()> {
    if read_own(path).is_some_and(|existing| existing == data) {
        return Ok(());
    }
    write_atomic(path, data)
}

/// `rename`, retried briefly while another process (an indexer, an antivirus scanner, the cloud
/// client) has the file open without sharing.
pub(crate) fn rename_retrying(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt < 20 && is_sharing_violation(&error) => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(25 * attempt.min(4)));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(windows)]
fn is_sharing_violation(error: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED (a file pending deletion or opened for scanning), ERROR_SHARING_VIOLATION,
    // ERROR_LOCK_VIOLATION.
    matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(not(windows))]
fn is_sharing_violation(_error: &io::Error) -> bool {
    false
}

/// Moves `from` to `to` unless `to` already exists (`FileManager.moveItem`, which never replaces).
pub(crate) fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => {
            let _ = fs::remove_file(from);
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => {
            // File systems without hard links (FAT, some network shares).
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "the destination already exists",
                ));
            }
            rename_retrying(from, to)
        }
    }
}

/// A file time as Foundation reads it.
pub(crate) fn swift_date(time: SystemTime) -> SwiftDate {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => SwiftDate::from_unix(after.as_secs_f64()),
        Err(before) => SwiftDate::from_unix(-before.duration().as_secs_f64()),
    }
}

/// When `path` was last modified.
pub(crate) fn modified(path: &Path) -> Option<SwiftDate> {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .map(swift_date)
}
