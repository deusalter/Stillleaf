//! `ReaderStateTransfer.swift`: offline per-edition state transfer, not a whole-library archive or a
//! merge. The host closes the edition's reader and serializes preview and apply with its saves.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use stillleaf_epub::EpubPublication;

use crate::files::move_without_replacing;
use crate::json::{self, sorted_bytes};
use crate::state_store::ReaderStateStore;
use crate::validation::{self, MAXIMUM_BYTES};
use crate::ReaderStateError;

#[derive(Debug, thiserror::Error)]
pub enum ReaderStateTransferError {
    #[error("This edition has no saved reader state to export.")]
    NoState,
    #[error("Choose a regular reader-state JSON file within the size limit.")]
    UnsafeFile,
    #[error(
        "Review the differing saved state before explicitly replacing it. Notes are not merged."
    )]
    ConflictRequiresReplacement,
    #[error("The imported revision is older than the local state. Nothing was changed.")]
    StaleImport,
    #[error("Local reading changes arrived after the preview. Review the import again.")]
    LocalChanged,
    #[error(transparent)]
    State(#[from] ReaderStateError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReaderStateTransferExport {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportDisposition {
    NewEditionState,
    Identical,
    Replacement,
    Stale,
}

#[derive(Clone, Debug)]
pub struct ReaderStateImportPreview {
    pub edition_id: String,
    pub incoming_revision: f64,
    pub local_revision: Option<f64>,
    pub incoming_bookmarks: usize,
    pub incoming_annotations: usize,
    pub local_bookmarks: usize,
    pub local_annotations: usize,
    pub incoming_sha256: String,
    pub local_sha256: Option<String>,
    pub disposition: ImportDisposition,
    data: Vec<u8>,
    publication: EpubPublication,
}

pub struct ReaderStateTransfer<'a> {
    store: &'a ReaderStateStore,
    lock: Mutex<()>,
}

type Result<T> = std::result::Result<T, ReaderStateTransferError>;

impl<'a> ReaderStateTransfer<'a> {
    pub fn new(store: &'a ReaderStateStore) -> Self {
        ReaderStateTransfer {
            store,
            lock: Mutex::new(()),
        }
    }

    /// Writes the edition's portable state to `destination`, which must not exist yet.
    pub fn export(
        &self,
        publication: &EpubPublication,
        destination: &Path,
    ) -> Result<ReaderStateTransferExport> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let saved = self
            .store
            .load(publication)?
            .ok_or(ReaderStateTransferError::NoState)?;
        let data = canonical(&saved, publication)?;
        // Stage beside the destination; the move refuses to replace any existing file.
        let parent = destination.parent().unwrap_or(Path::new("."));
        let temporary = parent.join(format!(".reader-state-export-{}", stillleaf_core::new_id()));
        let result = (|| -> Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
            }
            move_without_replacing(&temporary, destination)?;
            Ok(())
        })();
        let _ = fs::remove_file(&temporary);
        result?;
        Ok(ReaderStateTransferExport {
            path: destination.to_path_buf(),
            sha256: digest(&data),
            bytes: data.len(),
        })
    }

    /// Reads a state file and compares it with what is saved, without changing anything.
    pub fn preview_import(
        &self,
        source: &Path,
        publication: &EpubPublication,
    ) -> Result<ReaderStateImportPreview> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let metadata = fs::symlink_metadata(source)?;
        if !metadata.is_file() || metadata.len() > MAXIMUM_BYTES as u64 {
            return Err(ReaderStateTransferError::UnsafeFile);
        }
        let mut bytes = Vec::new();
        fs::File::open(source)?
            .take(MAXIMUM_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAXIMUM_BYTES {
            return Err(ReaderStateTransferError::UnsafeFile);
        }
        let incoming = canonical(&bytes, publication)?;
        let local = self
            .store
            .load(publication)?
            .map(|data| canonical(&data, publication))
            .transpose()?;
        let incoming_revision = validation::revision(&incoming)?;
        let local_revision = local.as_deref().map(validation::revision).transpose()?;
        let incoming_hash = digest(&incoming);
        let local_hash = local.as_deref().map(digest);
        let disposition = if local_hash.as_deref() == Some(incoming_hash.as_str()) {
            ImportDisposition::Identical
        } else if local_revision.is_some_and(|l| incoming_revision < l) {
            ImportDisposition::Stale
        } else if local.is_none() {
            ImportDisposition::NewEditionState
        } else {
            ImportDisposition::Replacement
        };
        let (incoming_bookmarks, incoming_annotations) = counts(&incoming);
        let (local_bookmarks, local_annotations) = local.as_deref().map(counts).unwrap_or((0, 0));
        Ok(ReaderStateImportPreview {
            edition_id: publication.id.clone(),
            incoming_revision,
            local_revision,
            incoming_bookmarks,
            incoming_annotations,
            local_bookmarks,
            local_annotations,
            incoming_sha256: incoming_hash,
            local_sha256: local_hash,
            disposition,
            data: incoming,
            publication: publication.clone(),
        })
    }

    /// Applies a preview. Returns false for an identical no-op. A differing state of an equal or
    /// newer revision is applied only with `replacing_existing`.
    pub fn apply(
        &self,
        preview: &ReaderStateImportPreview,
        replacing_existing: bool,
    ) -> Result<bool> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let local = self
            .store
            .load(&preview.publication)?
            .map(|data| canonical(&data, &preview.publication))
            .transpose()?;
        if local.as_deref().map(digest) != preview.local_sha256 {
            return Err(ReaderStateTransferError::LocalChanged);
        }
        match preview.disposition {
            ImportDisposition::Identical => return Ok(false),
            ImportDisposition::Stale => return Err(ReaderStateTransferError::StaleImport),
            ImportDisposition::Replacement if !replacing_existing => {
                return Err(ReaderStateTransferError::ConflictRequiresReplacement)
            }
            _ => {}
        }
        self.store.save(&preview.data, &preview.publication)?;
        Ok(true)
    }
}

fn digest(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn counts(data: &[u8]) -> (usize, usize) {
    let state = json::object(data).unwrap_or_default();
    let len = |key: &str| state.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    (len("bookmarks"), len("annotations"))
}

fn pick(object: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    object
        .iter()
        .filter(|(k, _)| keys.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn locator(value: Option<&Value>) -> Value {
    let Some(value) = value.and_then(Value::as_object) else {
        return Value::Null;
    };
    let mut result = pick(value, &["href", "type", "title"]);
    if let Some(locations) = value.get("locations").and_then(Value::as_object) {
        result.insert(
            "locations".into(),
            Value::Object(pick(
                locations,
                &[
                    "progression",
                    "totalProgression",
                    "position",
                    "fragments",
                    "cssSelector",
                    "partialCfi",
                    "domRange",
                ],
            )),
        );
    }
    if let Some(context) = value.get("text").and_then(Value::as_object) {
        result.insert(
            "text".into(),
            Value::Object(pick(context, &["before", "highlight", "after"])),
        );
    }
    Value::Object(result)
}

/// Only the portable contract fields; never arbitrary host or private fields.
fn canonical(data: &[u8], publication: &EpubPublication) -> Result<Vec<u8>> {
    validation::validate(data, publication)?;
    let source = json::object(data).ok_or(ReaderStateError::InvalidState)?;
    let mut result = pick(&source, &["schemaVersion", "editionId", "revision"]);
    result.insert("position".into(), locator(source.get("position")));
    let preferences = source
        .get("preferences")
        .and_then(Value::as_object)
        .ok_or(ReaderStateError::InvalidState)?;
    result.insert(
        "preferences".into(),
        Value::Object(pick(
            preferences,
            &[
                "theme",
                "fontFamily",
                "fontSize",
                "lineHeight",
                "measure",
                "scroll",
                "fontWeight",
                "textAlign",
                "hyphens",
                "letterSpacing",
                "wordSpacing",
                "columns",
                "margins",
                "contentWidth",
                "sideMargin",
                "immersive",
                "backgroundColor",
                "textColor",
            ],
        )),
    );
    for key in ["bookmarks", "annotations"] {
        let keys: &[&str] = if key == "bookmarks" {
            &["id", "label", "createdAt"]
        } else {
            &["id", "quote", "note", "color", "createdAt", "updatedAt"]
        };
        let items = source
            .get(key)
            .and_then(Value::as_array)
            .ok_or(ReaderStateError::InvalidState)?
            .iter()
            .map(|item| {
                let item = item.as_object().ok_or(ReaderStateError::InvalidState)?;
                let mut saved = pick(item, keys);
                saved.insert("locator".into(), locator(item.get("locator")));
                Ok(Value::Object(saved))
            })
            .collect::<std::result::Result<Vec<_>, ReaderStateError>>()?;
        result.insert(key.into(), Value::Array(items));
    }
    let bytes = sorted_bytes(&Value::Object(result));
    validation::validate(&bytes, publication)?;
    Ok(bytes)
}
