//! Serves the shared EPUB renderer and one edition's files to a reader window, like the Mac's
//! `ReaderSchemeHandler` and `ReaderResourceMap`.
//!
//! WebView2 sees the scheme as `https://reader.localhost/<session>/…`. Every request must name a live
//! session; nothing else is served. The renderer build is held in memory, and an edition's files are
//! read from disk when the page asks for them, so a large book is never loaded whole.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tauri::http::{header, Request, Response, StatusCode};

pub const SCHEME: &str = "reader";
/// Matches `ReaderResourceMap.maximumFileAssetBytes` on the Mac.
const MAXIMUM_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct Asset {
    pub data: Arc<Vec<u8>>,
    pub mime: &'static str,
}

/// A book file the renderer may fetch, by its index in the publication's resource list.
#[derive(Clone)]
pub struct FileAsset {
    pub path: PathBuf,
    pub mime: String,
}

pub struct ReaderSession {
    /// Proves a reader event came from this window's page; never part of a URL.
    pub token: String,
    pub files: Vec<FileAsset>,
    /// The renderer input, handed over once the page reports it is available.
    pub payload: Mutex<Option<String>>,
    /// The open edition, for saving its reader state and page maps. None for the empty sample reader.
    pub publication: Option<stillleaf_epub::EpubPublication>,
}

#[derive(Default)]
pub struct ReaderSessions {
    shell: Mutex<Option<Arc<HashMap<String, Asset>>>>,
    sessions: Mutex<HashMap<String, Arc<ReaderSession>>>,
}

impl ReaderSessions {
    /// Loads the renderer build once (`index.html` and everything beside it).
    pub fn load_shell(&self, folder: &Path) -> Result<(), String> {
        let mut guard = self.shell.lock().unwrap();
        if guard.is_some() {
            return Ok(());
        }
        if !folder.join("index.html").is_file() {
            return Err("Reader files are missing from this build.".into());
        }
        let mut assets = HashMap::new();
        collect(folder, folder, &mut assets)
            .map_err(|e| format!("Reader files could not be read: {e}"))?;
        *guard = Some(Arc::new(assets));
        Ok(())
    }

    pub fn insert(&self, id: String, session: ReaderSession) {
        self.sessions.lock().unwrap().insert(id, Arc::new(session));
    }

    pub fn remove(&self, id: &str) {
        self.sessions.lock().unwrap().remove(id);
    }

    /// Editions open in a reader now. Sync publishes them as they stand but does not write to them.
    pub fn open_editions(&self) -> Vec<String> {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .filter_map(|s| s.publication.as_ref().map(|p| p.id.clone()))
            .collect()
    }

    pub fn session(&self, id: &str) -> Option<Arc<ReaderSession>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    pub fn respond(&self, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
        if request.method() != tauri::http::Method::GET {
            return status(StatusCode::METHOD_NOT_ALLOWED);
        }
        let path = request.uri().path().trim_start_matches('/');
        let (session_id, rest) = path.split_once('/').unwrap_or((path, ""));
        let Some(session) = self.session(session_id) else {
            return status(StatusCode::NOT_FOUND);
        };
        if let Some(index) = rest.strip_prefix("book/") {
            let Some(file) = index
                .parse::<usize>()
                .ok()
                .and_then(|i| session.files.get(i))
            else {
                return status(StatusCode::NOT_FOUND);
            };
            return match read_bounded(&file.path) {
                Ok(data) => ok(data, &file.mime),
                Err(_) => status(StatusCode::NOT_FOUND),
            };
        }
        let name = if rest.is_empty() { "index.html" } else { rest };
        let shell = self.shell.lock().unwrap().clone();
        match shell.as_ref().and_then(|assets| assets.get(name)) {
            Some(asset) => ok(asset.data.as_ref().clone(), asset.mime),
            None => status(StatusCode::NOT_FOUND),
        }
    }
}

fn collect(root: &Path, folder: &Path, assets: &mut HashMap<String, Asset>) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(std::io::Error::other("symbolic link in the reader build"));
        }
        let path = entry.path();
        if kind.is_dir() {
            collect(root, &path, assets)?;
        } else if kind.is_file() {
            let relative = path.strip_prefix(root).map_err(std::io::Error::other)?;
            let key = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let mime = mime_for(&path);
            assets.insert(
                key,
                Asset {
                    data: Arc::new(fs::read(&path)?),
                    mime,
                },
            );
        }
    }
    Ok(())
}

/// The same short list as `ReaderLaunch.prepare` on the Mac.
fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html",
        "js" => "application/javascript",
        "css" => "text/css",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn read_bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > MAXIMUM_FILE_BYTES {
        return Err(std::io::Error::other("not a servable book file"));
    }
    fs::read(path)
}

fn ok(data: Vec<u8>, mime: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(data)
        .unwrap()
}

fn status(code: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(code)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Vec::new())
        .unwrap()
}
