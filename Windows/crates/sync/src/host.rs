//! The app's own data a sync pass works on, and the app's own ways of changing it.
//!
//! On the Mac, `FolderSync.sync` takes the app's journal, its reader-state store and folder, and
//! closures for listing, importing and deleting books. Here the data is a [`SyncHost`] (the open
//! journal, the publications root and the reader-state store) and the closures are a [`SyncHooks`]
//! implementation. The defaults do what the Mac's own sync test device does; the Windows app
//! overrides the ones it does differently (stopping its tracker, updating its library).

use std::fs;
use std::path::{Path, PathBuf};

use stillleaf_core::{BookRecord, ReadingStore, SwiftDate};
use stillleaf_epub::{import_epub, is_edition_id, EpubPublication};

use crate::page_maps::ReaderPageMapStore;
use crate::state_store::{suffixed, ReaderStateStore};

/// An error from one of the host's own steps. It is reported and the step is tried again next pass.
pub type HookError = Box<dyn std::error::Error + Send + Sync>;

/// A book on this device: its publication and its managed folder (`<root>/<edition>/`), which holds
/// `original.epub`.
#[derive(Clone, Debug, PartialEq)]
pub struct Edition {
    pub publication: EpubPublication,
    pub directory: PathBuf,
}

/// The app's data that a pass reads and writes.
pub struct SyncHost<'a> {
    /// The journal.
    pub journal: &'a mut ReadingStore,
    /// The managed EPUB library: `<publications>/<edition>/{original.epub, publication.json, …}`.
    pub publications: &'a Path,
    /// Reader state, in its own folder (`ReaderStateStore::directory`).
    pub reader_states: &'a ReaderStateStore,
}

impl SyncHost<'_> {
    /// The books in the publications root, read from their `publication.json` receipts, by id.
    pub fn editions(&self) -> Vec<Edition> {
        let Ok(entries) = fs::read_dir(self.publications) else {
            return Vec::new();
        };
        let mut editions: Vec<Edition> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                if !is_edition_id(&name) || !entry.file_type().ok()?.is_dir() {
                    return None;
                }
                let directory = entry.path();
                if !directory.join("original.epub").is_file() {
                    return None;
                }
                let receipt = fs::read(directory.join("publication.json")).ok()?;
                let publication = EpubPublication::from_json(&receipt).ok()?;
                (publication.id == name).then_some(Edition {
                    publication,
                    directory,
                })
            })
            .collect();
        editions.sort_by(|a, b| a.publication.id.cmp(&b.publication.id));
        editions
    }

    /// Imports an EPUB into the publications root and gives it a journal record when it has none.
    pub fn import_book(&mut self, file: &Path) -> Result<EpubPublication, HookError> {
        let outcome = import_epub(file, self.publications)?;
        let publication = outcome.publication;
        let id = format!("epub:{}", publication.id);
        if !self.journal.archive()?.books.iter().any(|b| b.id == id) {
            let mut book = BookRecord::new(
                id,
                publication.title.clone(),
                "stillleaf-epub",
                SwiftDate::now(),
            );
            book.author = publication.authors.first().cloned();
            self.journal.save_book(&book)?;
        }
        Ok(publication)
    }

    /// Deletes a book and its history, its files, its reader state and its page maps.
    pub fn delete_book(&mut self, book_id: &str) -> Result<(), HookError> {
        self.journal.delete_book(book_id)?;
        if let Some(edition) = crate::folder::edition_id_of_book(book_id) {
            let directory = self.publications.join(&edition);
            if directory.exists() {
                fs::remove_dir_all(&directory)?;
            }
            let state = self
                .reader_states
                .directory()
                .join(format!("{edition}.json"));
            for path in [suffixed(&state, ".bak"), state] {
                let _ = fs::remove_file(path);
            }
            ReaderPageMapStore::beside(self.reader_states.directory()).remove_edition(&edition);
        }
        Ok(())
    }
}

/// The host's own steps in a pass. Every method has a default that works on the [`SyncHost`].
pub trait SyncHooks {
    /// The books on this device. Asked again after books are imported.
    fn editions(&mut self, host: &mut SyncHost<'_>) -> Vec<Edition> {
        host.editions()
    }

    /// Called once, just before the journal is first changed, and not at all on a pass with
    /// nothing to merge: an app stops its tracker here.
    fn will_change_journal(&mut self, _host: &mut SyncHost<'_>) -> Result<(), HookError> {
        Ok(())
    }

    /// Adds a book file from the sync folder to this device.
    fn import_book(&mut self, host: &mut SyncHost<'_>, file: &Path) -> Result<(), HookError> {
        host.import_book(file).map(drop)
    }

    /// Removes a book (and its history) that another device deleted.
    fn delete_book(&mut self, host: &mut SyncHost<'_>, book_id: &str) -> Result<(), HookError> {
        host.delete_book(book_id)
    }

    /// Removes a session that another device deleted.
    fn delete_session(
        &mut self,
        host: &mut SyncHost<'_>,
        session_id: &str,
    ) -> Result<(), HookError> {
        host.journal.delete_session(session_id)?;
        Ok(())
    }
}

/// The default hooks, for hosts with nothing of their own to add.
#[derive(Clone, Copy, Debug, Default)]
pub struct LibraryHooks;

impl SyncHooks for LibraryHooks {}
