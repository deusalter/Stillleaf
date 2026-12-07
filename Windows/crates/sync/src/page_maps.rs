//! `ReaderPageMapStore.swift`: whole-book screen counts the renderer measured, per book and layout, so
//! a reopened book shows its page count at once. A disposable display cache: it is never reading
//! state, progress or evidence, and any damage only means counting again.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::Value;
use stillleaf_epub::{is_edition_id, EpubPublication};

use crate::files::{read_bounded, write_atomic};
use crate::json::{number, utf16_len};
use crate::state_store::create_private_dir;

pub const MAXIMUM_MAPS: usize = 12;
pub const MAXIMUM_KEY_LENGTH: usize = 8_192;
pub const MAXIMUM_COUNT: u32 = 1_000_000;
const MAXIMUM_FILE_BYTES: usize = 4 * 1_024 * 1_024;

/// One layout's screen count per spine item, as the renderer reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PageMap {
    pub key: String,
    pub counts: Vec<u32>,
}

pub struct ReaderPageMapStore {
    root: PathBuf,
    lock: Mutex<()>,
}

impl ReaderPageMapStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        ReaderPageMapStore {
            root: directory.into(),
            lock: Mutex::new(()),
        }
    }

    /// The store kept beside a reader-state folder, in its `PageMaps` subfolder.
    pub fn beside(state_directory: &Path) -> Self {
        Self::new(state_directory.join("PageMaps"))
    }

    /// Saved maps for this book, most recent first.
    pub fn load(&self, publication: &EpubPublication) -> Vec<PageMap> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.load_unlocked(publication)
    }

    fn load_unlocked(&self, publication: &EpubPublication) -> Vec<PageMap> {
        let Some(path) = self.file(publication) else {
            return Vec::new();
        };
        let Ok(data) = read_bounded(&path, MAXIMUM_FILE_BYTES as u64) else {
            return Vec::new();
        };
        let Ok(Value::Array(maps)) = serde_json::from_slice::<Value>(&data) else {
            return Vec::new();
        };
        maps.iter()
            .filter_map(|m| validated(m, publication.spine.len()))
            .take(MAXIMUM_MAPS)
            .collect()
    }

    /// Keeps one finished map (renderer JSON) as the most recent for its layout. Malformed maps are
    /// ignored and return false.
    pub fn record(&self, data: &[u8], publication: &EpubPublication) -> bool {
        if data.len() > MAXIMUM_FILE_BYTES {
            return false;
        }
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            return false;
        };
        let Some(map) = validated(&value, publication.spine.len()) else {
            return false;
        };
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let Some(path) = self.file(publication) else {
            return false;
        };
        let current = self.load_unlocked(publication);
        let mut maps = vec![map.clone()];
        maps.extend(current.into_iter().filter(|m| m.key != map.key));
        maps.truncate(MAXIMUM_MAPS);
        let Ok(bytes) = serde_json::to_vec(&maps) else {
            return false;
        };
        create_private_dir(&self.root).is_ok() && write_atomic(&path, &bytes).is_ok()
    }

    /// Forgets this book's maps, for hosts that delete a book's reader state with it.
    pub fn remove(&self, publication: &EpubPublication) {
        self.remove_edition(&publication.id);
    }

    /// Forgets an edition's maps by its id.
    pub fn remove_edition(&self, edition_id: &str) {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        if is_edition_id(edition_id) {
            let _ = fs::remove_file(self.root.join(format!("{edition_id}.json")));
        }
    }

    fn file(&self, publication: &EpubPublication) -> Option<PathBuf> {
        is_edition_id(&publication.id).then(|| self.root.join(format!("{}.json", publication.id)))
    }
}

fn validated(value: &Value, chapters: usize) -> Option<PageMap> {
    let map = value.as_object()?;
    if map.len() != 2 || chapters == 0 {
        return None;
    }
    let key = map.get("key")?.as_str()?;
    let raw = map.get("counts")?.as_array()?;
    if key.is_empty() || utf16_len(key) > MAXIMUM_KEY_LENGTH || raw.len() != chapters {
        return None;
    }
    let counts = raw
        .iter()
        .map(|v| {
            let n = number(Some(v))?;
            (n.round() == n && n >= 1.0 && n <= f64::from(MAXIMUM_COUNT)).then_some(n as u32)
        })
        .collect::<Option<Vec<u32>>>()?;
    Some(PageMap {
        key: key.to_owned(),
        counts,
    })
}
