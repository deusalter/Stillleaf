//! `EPUBAssetRemoval.swift`: removes only a complete, validated app-managed edition, optionally
//! exporting a verified copy of the original first. Journal data belongs outside this root.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sha2::{Digest, Sha256};

use crate::importer::is_edition_id;
use crate::paths::safe_path;
use crate::publication::EpubPublication;
use crate::zip::join;

const ORIGINAL_LIMIT: u64 = 128 * 1024 * 1024;
const RESOURCE_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalResult {
    pub publication_id: String,
    pub exported_original: Option<PathBuf>,
    pub trashed_directory: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum RemovalError {
    #[error("{0}")]
    Invalid(String),
    #[error("{}", trash_failed_message(.message, .exported_original))]
    TrashFailed {
        message: String,
        exported_original: Option<PathBuf>,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

fn trash_failed_message(message: &str, exported: &Option<PathBuf>) -> String {
    match exported {
        Some(path) => format!(
            "The EPUB was saved at {}, but the managed copy could not be moved to Trash: {message}",
            path.display()
        ),
        None => format!("The managed EPUB could not be moved to Trash: {message}"),
    }
}

fn invalid(message: &str) -> RemovalError {
    RemovalError::Invalid(message.to_owned())
}

type Result<T> = std::result::Result<T, RemovalError>;

/// Moves an edition directory to the Recycle Bin (or elsewhere) and returns where it went.
pub type TrashOperation = Box<dyn Fn(&Path) -> io::Result<PathBuf> + Send + Sync>;

/// The host must serialize removal with imports and reader access to the same edition.
pub struct EpubAssetRemoval {
    root: PathBuf,
    trash: TrashOperation,
    lock: Mutex<()>,
}

/// One-shot form of [`EpubAssetRemoval::remove`].
pub fn remove_publication(
    library_root: &Path,
    publication_id: &str,
    export: Option<&Path>,
    trash: impl Fn(&Path) -> io::Result<PathBuf> + Send + Sync + 'static,
) -> Result<RemovalResult> {
    EpubAssetRemoval::new(library_root, Box::new(trash)).remove(publication_id, export)
}

impl EpubAssetRemoval {
    /// There is no built-in Recycle Bin operation (that needs the Windows shell API); the host passes one.
    pub fn new(directory: impl Into<PathBuf>, trash: TrashOperation) -> Self {
        EpubAssetRemoval {
            root: directory.into(),
            trash,
            lock: Mutex::new(()),
        }
    }

    pub fn remove(&self, publication_id: &str, export: Option<&Path>) -> Result<RemovalResult> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !is_edition_id(publication_id) {
            return Err(invalid("Invalid managed edition identifier."));
        }
        no_symbolic_components(&self.root)?;
        let edition = self.root.join(publication_id);
        directory(&self.root)?;
        directory(&edition)?;
        let top: HashSet<String> = fs::read_dir(&edition)?
            .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<_>>()?;
        let expected: HashSet<String> = ["original.epub", "publication.json", "resources"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if top != expected {
            return Err(invalid("The managed edition is incomplete or contains additional data; no files were removed."));
        }
        let original = edition.join("original.epub");
        let receipt = edition.join("publication.json");
        regular(&original, ORIGINAL_LIMIT)?;
        regular(&receipt, 4 * 1024 * 1024)?;
        let publication = EpubPublication::from_json(&fs::read(&receipt)?)?;
        if publication.id != publication_id
            || publication.resources.len() > 10000
            || publication.spine.is_empty()
        {
            return Err(invalid("The managed publication receipt is inconsistent."));
        }
        let resources = edition.join("resources");
        directory(&resources)?;
        let mut count = 0usize;
        walk(&resources, &mut count)?;
        for path in std::iter::once(&publication.package_path)
            .chain(publication.resources.iter().map(|r| &r.path))
        {
            safe_path(path).map_err(|e| RemovalError::Invalid(e.to_string()))?;
            regular(&join(&resources, path), RESOURCE_LIMIT)?;
        }
        let paths: HashSet<&String> = publication.resources.iter().map(|r| &r.path).collect();
        if !publication.spine.iter().all(|s| paths.contains(s))
            || publication
                .cover_path
                .as_ref()
                .is_some_and(|c| !paths.contains(c))
        {
            return Err(invalid(
                "The managed publication receipt references missing resources.",
            ));
        }
        if digest(&original)? != publication_id {
            return Err(invalid(
                "The managed original does not match this edition; no files were removed.",
            ));
        }
        let mut exported = None;
        if let Some(destination) = export {
            let parent = destination
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            no_symbolic_components(parent)?;
            directory(parent)?;
            let canonical_root = fs::canonicalize(&self.root)?;
            let canonical_destination =
                fs::canonicalize(parent)?.join(destination.file_name().unwrap_or_default());
            let is_epub = destination
                .extension()
                .is_some_and(|e| e.to_string_lossy().to_lowercase() == "epub");
            if canonical_destination.starts_with(&canonical_root) || !is_epub {
                return Err(invalid(
                    "Save the EPUB outside Stillleaf's managed library using an .epub filename.",
                ));
            }
            // Like `copyItem`, never replace an existing file; never pre-delete a user-selected destination.
            {
                let mut input = File::open(&original)?;
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(destination)?;
                io::copy(&mut input, &mut output)?;
                output.sync_all()?;
            }
            let verified = regular(destination, ORIGINAL_LIMIT).and_then(|_| {
                if digest(destination)? == publication_id {
                    Ok(())
                } else {
                    Err(invalid(
                        "Export verification failed; the managed EPUB was retained.",
                    ))
                }
            });
            if let Err(error) = verified {
                // Preserve this newly created export for inspection instead of risking removal of a changed destination.
                return Err(RemovalError::Invalid(format!(
                    "Export could not be verified at {}. The managed EPUB was retained: {error}",
                    destination.display()
                )));
            }
            exported = Some(destination.to_path_buf());
        }
        match (self.trash)(&edition) {
            Ok(trashed) => Ok(RemovalResult {
                publication_id: publication_id.to_owned(),
                exported_original: exported,
                trashed_directory: trashed,
            }),
            Err(error) => Err(RemovalError::TrashFailed {
                message: error.to_string(),
                exported_original: exported,
            }),
        }
    }
}

/// Every resource below `resources/` is a real directory or a bounded regular file; links fail.
fn walk(directory_path: &Path, count: &mut usize) -> Result<()> {
    for entry in fs::read_dir(directory_path)? {
        let path = entry?.path();
        *count += 1;
        if *count > 20000 {
            return Err(invalid("Managed resource tree exceeds expected bounds."));
        }
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            directory(&path)?;
            walk(&path, count)?;
        } else {
            regular(&path, RESOURCE_LIMIT)?;
        }
    }
    Ok(())
}

fn no_symbolic_components(path: &Path) -> Result<()> {
    for ancestor in path.ancestors().filter(|a| !a.as_os_str().is_empty()) {
        if fs::symlink_metadata(ancestor)?.file_type().is_symlink() {
            return Err(RemovalError::Invalid(format!(
                "Managed or export paths cannot pass through symbolic links: {}",
                ancestor.display()
            )));
        }
    }
    Ok(())
}

fn directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid("Missing or unsafe managed directory."));
    }
    Ok(())
}

/// The Mac also requires a hard-link count of 1; stable Rust exposes no link count on Windows.
fn regular(path: &Path, maximum: u64) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > maximum {
        return Err(invalid("Missing, shared, or unsafe managed file."));
    }
    Ok(())
}

fn digest(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 65536];
    let mut count = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        count += read as u64;
        if count > ORIGINAL_LIMIT {
            return Err(invalid("EPUB exceeds verification bounds."));
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex::encode(hash.finalize()))
}
