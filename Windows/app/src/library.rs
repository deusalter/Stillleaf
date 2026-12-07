//! The journal and the managed book files, and what the Library window sees of them.
//!
//! Imported EPUBs are registered exactly as the Mac's `AppModel.registerPublication` does, so a synced
//! journal names the same book the same way on every device.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use stillleaf_core::{BookFormat, BookRecord, IntervalDisposition, ReadingStore, SwiftDate};
use stillleaf_epub::{CoverCache, EpubPublication, EpubPublicationImporter, ImportOutcome};
use stillleaf_rules::MergeResolver;
use stillleaf_sync::{ReaderPageMapStore, ReaderStateStore};
use tauri::http::{header, Request, Response, StatusCode};

pub const COVER_SCHEME: &str = "library";

/// Where this user's Stillleaf data lives (`%APPDATA%\com.stillleaf.windows`).
pub struct Paths {
    pub root: PathBuf,
    pub history: PathBuf,
    pub publications: PathBuf,
    pub covers: PathBuf,
    pub reader_state: PathBuf,
}

impl Paths {
    pub fn new(root: &Path) -> Self {
        Paths {
            root: root.to_path_buf(),
            history: root.join("history.sqlite"),
            publications: root.join("Publications"),
            covers: root.join("Covers"),
            reader_state: root.join("ReaderState"),
        }
    }
}

pub struct Library {
    pub paths: Paths,
    store: Mutex<ReadingStore>,
    /// Each edition's place, bookmarks, highlights and appearance (`ReaderState/<edition>.json`).
    pub reader_states: ReaderStateStore,
    /// Saved screen counts per layout (`ReaderState/PageMaps`), never progress or evidence.
    pub page_maps: ReaderPageMapStore,
}

/// One Library entry. Merged books show once, as the book they were merged into (the Mac's
/// `canonicalLibraryBook`), with every merged copy's reading counted together.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookView {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) author: Option<String>,
    /// Set for books this device can open in the reader: this book's EPUB, or a merged copy's.
    pub(crate) edition_id: Option<String>,
    /// A `library` protocol URL, when the book (or, failing that, a merged copy) has a local cover.
    pub(crate) cover: Option<String>,
    pub(crate) audiobook: bool,
    /// Credited reading time from the effective (corrected) intervals, merged copies included.
    pub(crate) seconds: f64,
    pub(crate) last_read: Option<f64>,
    pub(crate) tracking_excluded: bool,
    pub(crate) sharing_excluded: bool,
    /// The books merged into this one, each of which can be unmerged.
    pub(crate) merged: Vec<MergedBook>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergedBook {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) author: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub(crate) books: Vec<BookView>,
}

impl Snapshot {
    /// The first book this device can open, for development smoke runs.
    pub fn first_edition(&self) -> Option<String> {
        self.books.iter().find_map(|b| b.edition_id.clone())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    file: String,
    imported: bool,
    duplicate: bool,
    title: Option<String>,
    pub message: Option<String>,
    /// The book's edition, when it is in the Library now.
    pub edition_id: Option<String>,
}

impl Library {
    pub fn open(root: &Path) -> Result<Self, String> {
        let paths = Paths::new(root);
        let store = ReadingStore::open(&paths.history).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&paths.reader_state).map_err(|e| e.to_string())?;
        let reader_states = ReaderStateStore::new(&paths.reader_state);
        let page_maps = ReaderPageMapStore::beside(&paths.reader_state);
        Ok(Library {
            paths,
            store: Mutex::new(store),
            reader_states,
            page_maps,
        })
    }

    pub fn with_store<T>(&self, work: impl FnOnce(&mut ReadingStore) -> T) -> T {
        let mut store = self.store.lock().unwrap();
        work(&mut store)
    }

    /// The Library's books, most recently read first, then by title.
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        self.with_store(|store| {
            let archive = store.archive().map_err(|e| e.to_string())?;
            let intervals = store.effective_intervals().map_err(|e| e.to_string())?;
            let resolver = MergeResolver::new(&archive.merges);
            let known: HashSet<&str> = archive.books.iter().map(|b| b.id.as_str()).collect();
            // A merge that points outside the journal leaves the book on its own.
            let canonical = |id: &str| -> String {
                let resolved = resolver.resolve(id);
                if known.contains(resolved.as_str()) {
                    resolved
                } else {
                    id.to_owned()
                }
            };
            let mut totals: HashMap<String, (f64, f64)> = HashMap::new();
            for interval in &intervals {
                if interval.disposition != IntervalDisposition::Credited {
                    continue;
                }
                let entry = totals
                    .entry(canonical(&interval.book_id))
                    .or_insert((0.0, f64::MIN));
                entry.0 += interval.duration;
                entry.1 = entry.1.max(interval.end.unix());
            }
            let mut members: HashMap<String, Vec<&BookRecord>> = HashMap::new();
            for book in &archive.books {
                let group = canonical(&book.id);
                if group != book.id {
                    members.entry(group).or_default().push(book);
                }
            }
            for group in members.values_mut() {
                group.sort_by(|a, b| a.id.cmp(&b.id));
            }
            let mut books: Vec<BookView> = archive
                .books
                .iter()
                .filter(|book| canonical(&book.id) == book.id)
                .map(|book| {
                    let (seconds, last) = totals
                        .get(book.id.as_str())
                        .copied()
                        .unwrap_or((0.0, f64::MIN));
                    let merged = members.get(&book.id).map(Vec::as_slice).unwrap_or(&[]);
                    let group = || std::iter::once(book).chain(merged.iter().copied());
                    let edition_id = group().find_map(|b| self.local_edition(b));
                    let cover = group().find_map(|b| self.cover_url(b));
                    BookView {
                        id: book.id.clone(),
                        title: book.title.clone(),
                        author: book.author.clone(),
                        edition_id,
                        cover,
                        audiobook: book.resolved_format() == BookFormat::Audiobook,
                        seconds,
                        last_read: (last > f64::MIN).then_some(last * 1000.0),
                        tracking_excluded: book.tracking_excluded,
                        sharing_excluded: book.sharing_excluded,
                        merged: merged
                            .iter()
                            .map(|b| MergedBook {
                                id: b.id.clone(),
                                title: b.title.clone(),
                                author: b.author.clone(),
                            })
                            .collect(),
                    }
                })
                .collect();
            books.sort_by(|a, b| {
                b.last_read
                    .unwrap_or(f64::MIN)
                    .total_cmp(&a.last_read.unwrap_or(f64::MIN))
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            });
            Ok(Snapshot { books })
        })
    }

    /// The book's EPUB edition, when this device has it.
    fn local_edition(&self, book: &BookRecord) -> Option<String> {
        book.id
            .strip_prefix("epub:")
            .filter(|id| {
                self.paths
                    .publications
                    .join(id)
                    .join("publication.json")
                    .is_file()
            })
            .map(str::to_owned)
    }

    /// `https://library.localhost/cover/<book id>`, when the book has a cover on this device.
    fn cover_url(&self, book: &BookRecord) -> Option<String> {
        book.cover_path
            .as_ref()
            .filter(|path| self.cover_file(path).is_some())
            .map(|_| {
                format!(
                    "https://{COVER_SCHEME}.localhost/cover/{}",
                    encode_component(&book.id)
                )
            })
    }

    /// Imports one EPUB and records it in the journal. Never opens a reader or credits reading.
    pub fn import(&self, source: &Path) -> ImportResult {
        let file = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match self.import_inner(source) {
            Ok(outcome) => ImportResult {
                file,
                imported: true,
                duplicate: outcome.already_imported(),
                title: Some(outcome.publication.title.clone()),
                message: None,
                edition_id: Some(outcome.edition_id.clone()),
            },
            Err(message) => ImportResult {
                file,
                imported: false,
                duplicate: false,
                title: None,
                message: Some(message),
                edition_id: None,
            },
        }
    }

    fn import_inner(&self, source: &Path) -> Result<ImportOutcome, String> {
        let outcome = EpubPublicationImporter::new(&self.paths.publications)
            .import_publication(source)
            .map_err(|e| e.to_string())?;
        self.register(&outcome.publication, &outcome.directory)?;
        Ok(outcome)
    }

    /// `AppModel.registerPublication`: `epub:<edition>`, authors joined with ", ", the EPUB's own cover.
    fn register(&self, publication: &EpubPublication, directory: &Path) -> Result<(), String> {
        let id = format!("epub:{}", publication.id);
        self.with_store(|store| {
            let existing = store
                .archive()
                .map_err(|e| e.to_string())?
                .books
                .into_iter()
                .find(|b| b.id == id);
            let mut book = existing.unwrap_or_else(|| {
                let mut book =
                    BookRecord::new(&id, &publication.title, "stillleaf-epub", SwiftDate::now());
                book.author =
                    (!publication.authors.is_empty()).then(|| publication.authors.join(", "));
                book
            });
            // Preserve an explicit choice across a repeated import.
            if book.cover_source.as_deref() != Some("Manual override") {
                if let Some(path) = &publication.cover_path {
                    let cover = CoverCache::new(&self.paths.covers)
                        .and_then(|cache| {
                            cache.explicit_epub_image(&directory.join("resources").join(path))
                        })
                        .ok();
                    book.cover_path = cover
                        .as_ref()
                        .map(|c| c.path.to_string_lossy().into_owned());
                    book.cover_source = cover.map(|c| c.source);
                }
            }
            store.save_book(&book).map_err(|e| e.to_string())
        })
    }

    /// The journal's record of one book.
    pub fn book(&self, id: &str) -> Option<BookRecord> {
        self.with_store(|store| store.archive().ok()?.books.into_iter().find(|b| b.id == id))
    }

    pub fn publication(&self, edition_id: &str) -> Result<(EpubPublication, PathBuf), String> {
        let outcome = EpubPublicationImporter::new(&self.paths.publications)
            .load_publication(edition_id)
            .map_err(|e| e.to_string())?;
        Ok((outcome.publication, outcome.directory))
    }

    /// A cover is served only from this device's managed Covers folder.
    fn cover_file(&self, path: &str) -> Option<PathBuf> {
        let covers = std::fs::canonicalize(&self.paths.covers).ok()?;
        let file = std::fs::canonicalize(path).ok()?;
        (file.starts_with(&covers) && file.is_file()).then_some(file)
    }

    /// `https://library.localhost/cover/<book id>`.
    pub fn respond(&self, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
        let not_found = || {
            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Vec::new())
                .unwrap()
        };
        let Some(id) = request
            .uri()
            .path()
            .strip_prefix("/cover/")
            .map(decode_component)
        else {
            return not_found();
        };
        let path = self.with_store(|store| {
            store
                .archive()
                .ok()?
                .books
                .into_iter()
                .find(|b| b.id == id)
                .and_then(|b| b.cover_path)
        });
        let Some(file) = path.and_then(|p| self.cover_file(&p)) else {
            return not_found();
        };
        let Ok(data) = std::fs::read(&file) else {
            return not_found();
        };
        let mime = match file
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => "image/png",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            _ => "image/jpeg",
        };
        Response::builder()
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "no-store")
            .header("X-Content-Type-Options", "nosniff")
            .body(data)
            .unwrap()
    }
}

fn encode_component(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode_component(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&value[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
