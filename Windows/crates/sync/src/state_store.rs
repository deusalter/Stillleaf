//! `ReaderStateStore.swift`: the reader's saved state per edition, outside the publication's files.
//!
//! `<directory>/<edition>.json` holds the state; `<edition>.json.bak` the one before it. A save whose
//! revision is older than what is saved is refused. When the primary file is damaged and the backup
//! is what loads, the damaged file is kept as `<edition>.json.recovery-<UUID>` before it is replaced.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use stillleaf_epub::{is_edition_id, EpubPublication};

use crate::files::{read_bounded, write_atomic};
use crate::validation::{self, MAXIMUM_BYTES};
use crate::ReaderStateError;

/// The host serializes access to one store instance; the lock guards one call at a time.
pub struct ReaderStateStore {
    root: PathBuf,
    lock: Mutex<()>,
}

impl ReaderStateStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        ReaderStateStore {
            root: directory.into(),
            lock: Mutex::new(()),
        }
    }

    /// The folder the states are kept in.
    pub fn directory(&self) -> &Path {
        &self.root
    }

    /// The file an edition's state is saved in. Its modification time is when the reader last saved.
    pub fn state_path(&self, publication: &EpubPublication) -> Result<PathBuf, ReaderStateError> {
        if !is_edition_id(&publication.id) {
            return Err(ReaderStateError::InvalidState);
        }
        Ok(self.root.join(format!("{}.json", publication.id)))
    }

    /// The saved state, falling back to the backup when the primary is damaged. `None` when
    /// neither exists.
    pub fn load(&self, publication: &EpubPublication) -> Result<Option<Vec<u8>>, ReaderStateError> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.validate_root()?;
        Ok(self.recover(publication)?.0)
    }

    /// Saves a valid state whose revision is not older than the saved one.
    pub fn save(&self, data: &[u8], publication: &EpubPublication) -> Result<(), ReaderStateError> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        validation::validate(data, publication)?;
        self.validate_root()?;
        let path = self.state_path(publication)?;
        let (previous, recovered) = self.recover(publication)?;
        if let Some(existing) = &previous {
            if validation::revision(data)? < validation::revision(existing)? {
                return Err(ReaderStateError::StaleRevision);
            }
        }
        create_private_dir(&self.root)?;
        if recovered && fs::symlink_metadata(&path).is_ok() {
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(ReaderStateError::InvalidState);
            }
            // Keep the damaged evidence before replacing the primary; never overwrite the backup.
            let evidence = suffixed(&path, &format!(".recovery-{}", stillleaf_core::new_id()));
            fs::copy(&path, evidence)?;
        } else if let Some(existing) = &previous {
            write_atomic(&suffixed(&path, ".bak"), existing)?;
        }
        write_atomic(&path, data)?;
        Ok(())
    }

    fn recover(
        &self,
        publication: &EpubPublication,
    ) -> Result<(Option<Vec<u8>>, bool), ReaderStateError> {
        let path = self.state_path(publication)?;
        let backup = suffixed(&path, ".bak");
        let primary_exists = fs::symlink_metadata(&path).is_ok();
        let backup_exists = fs::symlink_metadata(&backup).is_ok();
        if !primary_exists && !backup_exists {
            return Ok((None, false));
        }
        if let Some(data) = validated(&path, publication) {
            return Ok((Some(data), false));
        }
        if let Some(data) = validated(&backup, publication) {
            return Ok((Some(data), true));
        }
        Err(ReaderStateError::InvalidState)
    }

    /// Every existing folder above the store must be a real folder, not a link elsewhere. On macOS,
    /// the fixed `/var` and `/tmp` aliases that temporary folders live under are accepted.
    fn validate_root(&self) -> Result<(), ReaderStateError> {
        if !self.root.is_absolute() {
            return Err(ReaderStateError::InvalidState);
        }
        for ancestor in self.root.ancestors() {
            if ancestor.parent().is_none() {
                break; // `/` or a drive root such as `C:\`.
            }
            let Ok(metadata) = fs::symlink_metadata(ancestor) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                let target = fs::read_link(ancestor)?;
                let allowed = cfg!(target_os = "macos")
                    && ((ancestor == Path::new("/var") && target == Path::new("private/var"))
                        || (ancestor == Path::new("/tmp") && target == Path::new("private/tmp")));
                if !allowed {
                    return Err(ReaderStateError::InvalidState);
                }
            } else if !metadata.is_dir() {
                return Err(ReaderStateError::InvalidState);
            }
        }
        Ok(())
    }
}

fn validated(path: &Path, publication: &EpubPublication) -> Option<Vec<u8>> {
    let data = read_bounded(path, MAXIMUM_BYTES as u64).ok()?;
    validation::validate(&data, publication).ok()?;
    Some(data)
}

/// `url.appendingPathExtension(...)` on a name that already has one.
pub(crate) fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// Creates a folder (and its parents) readable only by this user where the platform has modes.
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
    }
}
