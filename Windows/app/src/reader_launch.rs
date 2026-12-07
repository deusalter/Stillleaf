//! What a reader window needs to open one edition: the book files it may fetch and the input for
//! `window.StillleafReader.open(...)`. A port of the Mac's `ReaderLaunch.prepare`, so both hosts hand
//! the renderer identical input.

use std::fs;
use std::path::Path;

use serde_json::{json, Map, Value};
use stillleaf_epub::{EpubNavigationLink, EpubPublication};

use crate::reader_protocol::{FileAsset, SCHEME};

/// `ReaderResourceMap.maximumFileAssetBytes`.
const MAXIMUM_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// The whole edition, as on the Mac.
const MAXIMUM_BOOK_BYTES: u64 = 256 * 1024 * 1024;

pub struct Prepared {
    pub files: Vec<FileAsset>,
    pub payload: String,
}

/// `ReaderResourceMap.isValidMIMEType`: printable ASCII with a slash, under 128 bytes.
fn valid_mime(value: &str) -> bool {
    !value.is_empty()
        && value.len() < 128
        && value.contains('/')
        && value.bytes().all(|b| (33..=126).contains(&b))
}

fn links(items: &[EpubNavigationLink]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|link| {
                let mut entry = Map::new();
                entry.insert("href".into(), Value::String(link.href.clone()));
                entry.insert("title".into(), Value::String(link.title.clone()));
                if let Some(children) = &link.children {
                    entry.insert("children".into(), links(children));
                }
                Value::Object(entry)
            })
            .collect(),
    )
}

/// Maps the edition's files for on-demand reads and builds the renderer input.
/// `directory` is the managed edition folder holding `resources/`.
pub fn prepare(
    publication: &EpubPublication,
    directory: &Path,
    session_id: &str,
    state: Option<Value>,
    page_maps: Option<Value>,
) -> Result<Prepared, String> {
    let missing = || "A book resource is missing. Import the book again.".to_string();
    let root = fs::canonicalize(directory.join("resources")).map_err(|_| missing())?;
    let mut total = 0u64;
    let mut files = Vec::with_capacity(publication.resources.len());
    let mut resources = Vec::with_capacity(publication.resources.len());
    for (index, item) in publication.resources.iter().enumerate() {
        // Imported paths were validated at import; still confirm each file sits inside this edition.
        if item.path.starts_with('/') || item.path.starts_with('\\') {
            return Err(missing());
        }
        let file = root.join(&item.path);
        let metadata = fs::symlink_metadata(&file).map_err(|_| missing())?;
        let resolved = fs::canonicalize(&file).map_err(|_| missing())?;
        if !metadata.is_file() || !resolved.starts_with(&root) {
            return Err(missing());
        }
        let size = metadata.len();
        total += size;
        if size > MAXIMUM_FILE_BYTES || total > MAXIMUM_BOOK_BYTES {
            return Err("Book resources exceed the reader size limit.".into());
        }
        // The renderer decides from the manifest type; the response header only needs to be well formed.
        let served = if valid_mime(&item.media_type) {
            item.media_type.clone()
        } else {
            "application/octet-stream".into()
        };
        let url = format!("https://{SCHEME}.localhost/{session_id}/book/{index}");
        resources
            .push(json!({ "href": item.path, "type": item.media_type, "url": url, "size": size }));
        files.push(FileAsset {
            path: resolved,
            mime: served,
        });
    }

    let reading_order: Vec<Value> = publication
        .spine
        .iter()
        .map(|path| {
            let kind = publication
                .resources
                .iter()
                .find(|r| &r.path == path)
                .map(|r| r.media_type.as_str())
                .unwrap_or("application/xhtml+xml");
            json!({ "href": path, "type": kind })
        })
        .collect();

    let mut input = Map::new();
    input.insert("editionId".into(), json!(publication.id));
    input.insert("title".into(), json!(publication.title));
    input.insert("creators".into(), json!(publication.authors));
    input.insert(
        "layout".into(),
        json!(publication.layout.as_deref().unwrap_or("reflowable")),
    );
    input.insert("canReturnToLibrary".into(), json!(true));
    // Continuous reads as one scroll across chapters; without this, scroll mode stops at each chapter end.
    input.insert("experimentalContinuous".into(), json!(true));
    input.insert("contentProgress".into(), json!(true));
    input.insert("readingOrder".into(), Value::Array(reading_order));
    input.insert("resources".into(), Value::Array(resources));
    for (key, value) in [
        ("toc", &publication.toc),
        ("landmarks", &publication.landmarks),
        ("pageList", &publication.page_list),
    ] {
        if let Some(items) = value {
            input.insert(key.into(), links(items));
        }
    }
    if let Some(language) = publication.languages.as_ref().and_then(|l| l.first()) {
        input.insert("language".into(), json!(language));
    }
    if let Some(direction) = &publication.reading_progression {
        input.insert("readingProgression".into(), json!(direction));
    }
    if let Some(state) = state {
        input.insert("state".into(), state);
    }
    if let Some(maps) = page_maps {
        input.insert("pageMaps".into(), maps);
    }
    Ok(Prepared {
        files,
        payload: Value::Object(input).to_string(),
    })
}
