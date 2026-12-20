//! The EPUB part of `CoverCache.swift`: an imported edition's declared cover, copied into a
//! content-addressed cache as `<sha256>.image`. Apple Books plist lookups are Mac-only and omitted.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{ImportError, Result};
use crate::paths::safe_path;
use crate::publication::EpubPublication;
use crate::zip::join;

/// The `coverSource` the Mac records for a cover taken from an imported EPUB's manifest.
pub const COVER_SOURCE_EPUB: &str = "EPUB embedded cover";
const COVER_LIMIT: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedCover {
    pub path: PathBuf,
    pub source: String,
}

/// The cover file inside a managed edition (`<edition>/resources/<coverPath>`), if one is declared.
pub fn publication_cover_file(
    edition_directory: &Path,
    publication: &EpubPublication,
) -> Option<PathBuf> {
    let cover = publication.cover_path.as_deref()?;
    let path = safe_path(cover).ok()?;
    Some(join(&edition_directory.join("resources"), &path))
}

pub struct CoverCache {
    directory: PathBuf,
}

impl CoverCache {
    pub fn new(directory: impl Into<PathBuf>) -> Result<Self> {
        let directory = directory.into();
        fs::create_dir_all(&directory)?;
        Ok(CoverCache { directory })
    }

    /// `explicitEPUBImage(from:)`: caches the image at `file` and records it as the EPUB's cover.
    pub fn explicit_epub_image(&self, file: &Path) -> Result<CachedCover> {
        let data = bounded_image(file)?;
        self.cache(&data, COVER_SOURCE_EPUB)
    }

    fn cache(&self, data: &[u8], source: &str) -> Result<CachedCover> {
        let digest = hex::encode(Sha256::digest(data));
        let output = self.directory.join(format!("{digest}.image"));
        if !output.exists() {
            let temporary = self
                .directory
                .join(format!(".{digest}.{}.tmp", uuid::Uuid::new_v4().simple()));
            {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temporary)?;
                file.write_all(data)?;
                file.sync_all()?;
            }
            if let Err(error) = fs::rename(&temporary, &output) {
                let _ = fs::remove_file(&temporary);
                // Another writer may have cached the same bytes meanwhile; identical content is fine.
                if !output.exists() {
                    return Err(error.into());
                }
            }
        }
        Ok(CachedCover {
            path: output,
            source: source.to_owned(),
        })
    }
}

fn bounded_image(file: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(file)?;
    if metadata.len() > COVER_LIMIT {
        return Err(ImportError::invalid("Cover exceeds the 20 MB limit."));
    }
    let data = fs::read(file)?;
    if !is_supported_image(&data) {
        return Err(ImportError::invalid(
            "The selected file is not a supported image.",
        ));
    }
    Ok(data)
}

/// Stands in for `NSImage(data:)?.isValid`: a signature check for the formats covers use.
fn is_supported_image(data: &[u8]) -> bool {
    data.starts_with(&[0xFF, 0xD8, 0xFF])
        || data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(b"GIF87a")
        || data.starts_with(b"GIF89a")
        || (data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP")
        || data.starts_with(b"BM")
        || data.starts_with(b"II*\0")
        || data.starts_with(b"MM\0*")
}
