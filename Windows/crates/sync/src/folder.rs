//! `FolderSync.swift`: sync between a reader's own devices through a folder they choose.
//!
//! There is no server and no account: whatever keeps the folder the same on each device carries the
//! data. Every device writes only inside its own subfolder, so two devices never write the same file
//! and the folder's own syncing has nothing to reconcile. Book files are named by the hash of their
//! bytes, so two devices that both add one write identical files.
//!
//! ```text
//! <folder>/stillleaf-sync.json                         what this folder is, and its format version
//! <folder>/devices/<device id>/device.json             the device's name
//! <folder>/devices/<device id>/journal.json            its whole journal, in the JSON export format
//! <folder>/devices/<device id>/tombstones.json         what it has deleted
//! <folder>/devices/<device id>/reader/<edition>.json   its place, bookmarks and highlights in a book
//! <folder>/books/<edition>.epub                        the books themselves
//! ```
//!
//! A pass ([`FolderSync::sync`]) runs: `pull`, apply `deletions`, merge journals, import missing
//! books, `merge_reader_states`, `offer_books`, `push`. The steps are public for hosts that need to
//! run them apart.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stillleaf_core::{
    codec, HistoryArchive, ReadingStoreError, SwiftDate, SyncMergeReport, SyncTombstones,
};
use stillleaf_epub::is_edition_id;

use crate::files::{
    icloud_stub, is_cloud_placeholder, is_placeholder_path, modified, move_without_replacing,
    read_own, request_download, write_atomic, write_if_changed,
};
use crate::host::{Edition, SyncHooks, SyncHost};
use crate::json::sorted_bytes;
use crate::reader_sync::{self, ReaderRecord};
use crate::state_store::ReaderStateStore;

/// The folder format this version writes and reads.
pub const FORMAT_VERSION: i64 = 1;
/// How long a deletion is remembered: 400 days. Any device that syncs at all applies it well within.
pub const TOMBSTONE_LIFETIME: f64 = 400.0 * 86_400.0;
/// The platform name a Windows device publishes in its `device.json`.
pub const PLATFORM_WINDOWS: &str = "windows";
/// The largest file a pass reads from the folder.
pub const MAXIMUM_READ_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FolderSyncError {
    #[error("The sync folder can't be reached. Check that it still exists and that this device can open it.")]
    FolderUnavailable,
    #[error("This sync folder was written by a newer version of Stillleaf. Update Stillleaf on this device to sync.")]
    NewerFormat,
    #[error(
        "That folder holds something else called a Stillleaf sync folder. Choose another folder."
    )]
    NotASyncFolder,
    #[error("File error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] ReadingStoreError),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Host(crate::host::HookError),
}

type Result<T> = std::result::Result<T, FolderSyncError>;

/// A device as it names itself in `devices/<id>/device.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub updated_at: SwiftDate,
}

/// What this device remembers about one book between syncs, to notice what its reader removed or
/// moved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EditionMemory {
    pub bookmarks: BTreeSet<String>,
    pub annotations: BTreeSet<String>,
    pub removed_bookmarks: BTreeMap<String, SwiftDate>,
    pub removed_annotations: BTreeMap<String, SwiftDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_at: Option<SwiftDate>,
}

/// What this device remembers between syncs (`sync.json`). It lives in the app's own storage, never
/// in the sync folder. Only the device's identity is required when it is read, so a file written by
/// an older version still reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    #[serde(rename = "deviceID")]
    pub device_id: String,
    #[serde(default)]
    pub tombstones: SyncTombstones,
    /// Editions removed from this device on purpose with their history kept: not to be fetched again.
    #[serde(default)]
    pub declined_editions: BTreeSet<String>,
    #[serde(default)]
    pub editions: BTreeMap<String, EditionMemory>,
    /// A digest of each other device's journal file as last merged. An unchanged file is not merged
    /// again, so an idle pass never touches the journal (or the tracker that sits on it).
    #[serde(default)]
    pub merged_journals: BTreeMap<String, String>,
    /// Books deleted and then imported again, by edition, with when they came back. A deletion older
    /// than this no longer keeps the book's file out of the folder or off this device.
    #[serde(default)]
    pub revived_editions: BTreeMap<String, SwiftDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<SwiftDate>,
}

impl Memory {
    pub fn new(device_id: impl Into<String>) -> Self {
        Memory {
            device_id: device_id.into(),
            tombstones: SyncTombstones::default(),
            declined_editions: BTreeSet::new(),
            editions: BTreeMap::new(),
            merged_journals: BTreeMap::new(),
            revived_editions: BTreeMap::new(),
            last_sync: None,
        }
    }
}

/// Everything the other devices have published, read in one go.
#[derive(Clone, Debug, Default)]
pub struct Incoming {
    pub devices: Vec<Device>,
    /// Each device's journal file, still encoded: the store decodes and checks it when merging.
    pub journals: Vec<(Device, Vec<u8>)>,
    pub tombstones: SyncTombstones,
    pub reader_records: BTreeMap<String, Vec<ReaderRecord>>,
    /// Book files in the folder by edition id.
    pub books: BTreeMap<String, PathBuf>,
    /// Files the folder's syncing has not brought to this device yet. They are asked for and read
    /// on a later pass.
    pub waiting_for_download: usize,
    pub warnings: Vec<String>,
}

/// What one pass did, for the app to show and act on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub devices: Vec<Device>,
    pub journal: SyncMergeReport,
    pub deleted_sessions: Vec<String>,
    pub deleted_books: Vec<String>,
    pub imported_books: usize,
    pub offered_books: usize,
    /// Editions whose saved place, bookmarks or highlights changed.
    pub reader_updates: Vec<String>,
    pub waiting_for_download: usize,
    pub warnings: Vec<String>,
}

impl Summary {
    /// True when the pass changed anything on this device.
    pub fn changed_local_data(&self) -> bool {
        self.journal.changed_anything()
            || !self.deleted_sessions.is_empty()
            || !self.deleted_books.is_empty()
            || self.imported_books > 0
            || !self.reader_updates.is_empty()
    }
}

/// How one pass runs.
#[derive(Clone, Debug)]
pub struct PassOptions {
    /// Editions open in a reader right now: published as they stand and not written to.
    pub busy: HashSet<String>,
    pub now: SwiftDate,
    /// False when the host copies its books into the folder itself (`offer_books`), perhaps on
    /// another thread.
    pub offers_books: bool,
}

impl PassOptions {
    pub fn at(now: SwiftDate) -> Self {
        PassOptions {
            busy: HashSet::new(),
            now,
            offers_books: true,
        }
    }
}

impl Default for PassOptions {
    fn default() -> Self {
        Self::at(SwiftDate::now())
    }
}

/// The edition a journal book id names, when the book is an imported EPUB (`epub:<edition>`).
pub fn edition_id_of_book(book_id: &str) -> Option<String> {
    let edition = book_id.strip_prefix("epub:")?;
    is_edition_id(edition).then(|| edition.to_owned())
}

fn digest(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// A device folder name: a hyphenated UUID, as `UUID(uuidString:)` accepts.
fn is_device_id(name: &str) -> bool {
    name.len() == 36 && uuid::Uuid::try_parse(name).is_ok()
}

/// One entry of a folder listing.
struct Entry {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

impl Entry {
    fn extension(&self) -> Option<&str> {
        Path::new(&self.name).extension().and_then(|e| e.to_str())
    }

    fn stem(&self) -> &str {
        Path::new(&self.name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
    }
}

pub struct FolderSync {
    folder: PathBuf,
    memory: Memory,
    memory_path: PathBuf,
    device_name: String,
    platform: String,
    outgoing_records: BTreeMap<String, ReaderRecord>,
    reader_warnings: Vec<String>,
}

impl FolderSync {
    /// `memory_path` is a file in the app's own storage (`sync.json`). A device keeps its identity
    /// for as long as that file lives; one that cannot be read starts a new identity.
    pub fn new(
        folder: impl Into<PathBuf>,
        memory_path: impl Into<PathBuf>,
        device_name: impl Into<String>,
        platform: impl Into<String>,
    ) -> Self {
        let memory_path = memory_path.into();
        let memory = fs::read(&memory_path)
            .ok()
            .and_then(|data| codec::decode::<Memory>(&data).ok())
            .unwrap_or_else(|| Memory::new(stillleaf_core::new_id()));
        FolderSync {
            folder: folder.into(),
            memory,
            memory_path,
            device_name: device_name.into(),
            platform: platform.into(),
            outgoing_records: BTreeMap::new(),
            reader_warnings: Vec::new(),
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    pub fn device_id(&self) -> &str {
        &self.memory.device_id
    }

    /// Books whose reader state could not be brought up to date on the last `merge_reader_states`.
    pub fn reader_warnings(&self) -> &[String] {
        &self.reader_warnings
    }

    fn devices_folder(&self) -> PathBuf {
        self.folder.join("devices")
    }

    /// This device's own folder, `devices/<id>`.
    pub fn own_folder(&self) -> PathBuf {
        self.devices_folder().join(&self.memory.device_id)
    }

    fn books_folder(&self) -> PathBuf {
        self.folder.join("books")
    }

    /// One whole pass, in the order that keeps every step consistent: read the folder, apply the
    /// other devices' deletions, merge their journals, fetch their books, merge reader state, then
    /// publish.
    ///
    /// A hook that fails to delete or import is reported in the summary and tried again next pass.
    pub fn sync(
        &mut self,
        host: &mut SyncHost<'_>,
        hooks: &mut dyn SyncHooks,
        options: &PassOptions,
    ) -> Result<Summary> {
        let mut summary = Summary::default();
        let incoming = self.pull()?;
        summary.devices = incoming.devices.clone();
        summary.waiting_for_download = incoming.waiting_for_download;
        summary.warnings = incoming.warnings.clone();
        let archive = host.journal.archive()?;
        let (sessions, books) = self.deletions(&incoming, &archive)?;
        let changed: Vec<&(Device, Vec<u8>)> = incoming
            .journals
            .iter()
            .filter(|(device, data)| {
                self.memory.merged_journals.get(&device.id) != Some(&digest(data))
            })
            .collect();
        if !sessions.is_empty() || !books.is_empty() || !changed.is_empty() {
            hooks
                .will_change_journal(host)
                .map_err(FolderSyncError::Host)?;
        }
        for id in sessions {
            match hooks.delete_session(host, &id) {
                Ok(()) => summary.deleted_sessions.push(id),
                Err(error) => summary.warnings.push(format!(
                    "A session deleted on another device could not be deleted here yet: {error}"
                )),
            }
        }
        for id in books {
            match hooks.delete_book(host, &id) {
                Ok(()) => summary.deleted_books.push(id),
                Err(error) => summary.warnings.push(format!(
                    "A book deleted on another device could not be deleted here yet: {error}"
                )),
            }
        }
        for (device, data) in changed {
            let merged = host
                .journal
                .decode_archive(data)
                .and_then(|archive| host.journal.merge_synced(&archive, &self.memory.tombstones));
            match merged {
                Ok(report) => {
                    summary.journal.add(&report);
                    self.memory
                        .merged_journals
                        .insert(device.id.clone(), digest(data));
                }
                Err(error) => summary.warnings.push(format!(
                    "{}'s journal could not be merged: {}",
                    device.name, error
                )),
            }
        }
        self.note_revivals(&host.journal.archive()?)?;
        let having: HashSet<String> = hooks
            .editions(host)
            .into_iter()
            .map(|e| e.publication.id)
            .collect();
        for file in self.missing_books(&incoming, &having) {
            match hooks.import_book(host, &file) {
                Ok(()) => summary.imported_books += 1,
                Err(error) => summary.warnings.push(format!(
                    "A book in the sync folder could not be added: {error}"
                )),
            }
        }
        let current = hooks.editions(host);
        summary.reader_updates = self.merge_reader_states(
            &incoming,
            &current,
            host.reader_states,
            &options.busy,
            options.now,
        )?;
        summary
            .warnings
            .extend(self.reader_warnings.iter().cloned());
        if options.offers_books {
            summary.offered_books = self.offer_books(&current)?;
        }
        self.push(host.journal, options.now)?;
        Ok(summary)
    }

    /// Publishes this device's journal, deletions and reader records without taking anything in:
    /// for when a full pass has to wait (a book is open and being recorded) but the other devices
    /// should still learn where this one has got to.
    pub fn publish(
        &mut self,
        host: &mut SyncHost<'_>,
        editions: &[Edition],
        now: SwiftDate,
    ) -> Result<()> {
        self.prepare_folder()?;
        // With nothing incoming, each book's record is its state as it stands on this device.
        self.merge_reader_states(
            &Incoming::default(),
            editions,
            host.reader_states,
            &HashSet::new(),
            now,
        )?;
        self.push(host.journal, now)
    }

    // MARK: - Things the host records as they happen

    pub fn record_deleted_session(&mut self, id: &str, at: SwiftDate) -> Result<()> {
        self.memory.tombstones.delete_session(id, at);
        self.save_memory()
    }

    /// The reader deleted a book and its history. Its file leaves the folder too, so no device
    /// offers it again.
    pub fn record_deleted_book(&mut self, book_id: &str, at: SwiftDate) -> Result<()> {
        self.memory.tombstones.delete_book(book_id, at);
        if let Some(edition) = edition_id_of_book(book_id) {
            self.memory.editions.remove(&edition);
            let _ = fs::remove_file(self.books_folder().join(format!("{edition}.epub")));
            let _ = fs::remove_file(
                self.own_folder()
                    .join("reader")
                    .join(format!("{edition}.json")),
            );
        }
        self.save_memory()
    }

    /// The reader removed a book's file from this device but kept its history: do not fetch it again.
    pub fn decline_edition(&mut self, edition_id: &str) -> Result<()> {
        self.memory.declined_editions.insert(edition_id.to_owned());
        self.memory.editions.remove(edition_id);
        self.save_memory()
    }

    /// This device no longer holds these books' reader state (all of them when `None`). What it
    /// remembered of their bookmarks and highlights must go too: a book that comes back empty has
    /// not had them removed.
    pub fn forget_editions(&mut self, edition_ids: Option<&[String]>) -> Result<()> {
        match edition_ids {
            Some(ids) => {
                for id in ids {
                    self.memory.editions.remove(id);
                }
            }
            None => {
                self.memory.editions.clear();
                self.memory.merged_journals.clear();
            }
        }
        self.save_memory()
    }

    /// This device's journal was replaced or lost rows (a restore, an import): merge every
    /// device's journal afresh.
    pub fn forget_merged_journals(&mut self) -> Result<()> {
        self.memory.merged_journals.clear();
        self.save_memory()
    }

    /// The reader imported the book here again themselves: it is wanted on this device, and if it
    /// had been deleted, that deletion no longer keeps its file from the other devices.
    pub fn accept_edition(&mut self, edition_id: &str, at: SwiftDate) -> Result<()> {
        let declined = self.memory.declined_editions.remove(edition_id);
        let deleted = self
            .memory
            .tombstones
            .books
            .contains_key(&format!("epub:{edition_id}"));
        if deleted {
            let entry = self
                .memory
                .revived_editions
                .entry(edition_id.to_owned())
                .or_insert(at);
            if *entry < at {
                *entry = at;
            }
        }
        if declined || deleted {
            self.save_memory()?;
        }
        Ok(())
    }

    /// True while a deletion still keeps this book's file out of the folder and off this device.
    fn deletion_holds(&self, edition: &str) -> bool {
        let Some(deleted) = self.memory.tombstones.books.get(&format!("epub:{edition}")) else {
            return false;
        };
        self.memory
            .revived_editions
            .get(edition)
            .copied()
            .unwrap_or(SwiftDate::distant_past())
            <= *deleted
    }

    /// A book the journal has seen again since it was deleted is a book once more: its file may
    /// travel. The journal says so on every device, because the new record crosses with it.
    fn note_revivals(&mut self, archive: &HistoryArchive) -> Result<()> {
        if self.memory.tombstones.books.is_empty() {
            return Ok(());
        }
        let mut revived: BTreeMap<String, SwiftDate> = self
            .memory
            .revived_editions
            .iter()
            .filter(|(edition, _)| {
                self.memory
                    .tombstones
                    .books
                    .contains_key(&format!("epub:{edition}"))
            })
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        for book in &archive.books {
            if !self.memory.tombstones.books.contains_key(&book.id)
                || self.memory.tombstones.covers(book)
            {
                continue;
            }
            let Some(edition) = edition_id_of_book(&book.id) else {
                continue;
            };
            let entry = revived.entry(edition).or_insert(book.observed_at);
            if *entry < book.observed_at {
                *entry = book.observed_at;
            }
        }
        if revived != self.memory.revived_editions {
            self.memory.revived_editions = revived;
            self.save_memory()?;
        }
        Ok(())
    }

    // MARK: - Reading the folder

    /// Makes the folder a sync folder if it is not one yet, then reads what every other device has
    /// published.
    pub fn pull(&mut self) -> Result<Incoming> {
        self.prepare_folder()?;
        let mut incoming = Incoming::default();
        let mut ignored = Incoming::default();
        for entry in listing(&self.devices_folder(), &mut ignored) {
            if !entry.is_dir || entry.name == self.memory.device_id || !is_device_id(&entry.name) {
                continue;
            }
            let id = entry.name.clone();
            let device = read_data(&entry.path.join("device.json"), &mut incoming)
                .and_then(|data| codec::decode::<Device>(&data).ok())
                .unwrap_or_else(|| Device {
                    id: id.clone(),
                    name: "Another device".into(),
                    platform: String::new(),
                    updated_at: SwiftDate::distant_past(),
                });
            if device.id != id {
                incoming
                    .warnings
                    .push("A device folder does not match the device it names.".into());
                continue;
            }
            incoming.devices.push(device.clone());
            if let Some(journal) = read_data(&entry.path.join("journal.json"), &mut incoming) {
                incoming.journals.push((device.clone(), journal));
            }
            if let Some(tombstones) = read_data(&entry.path.join("tombstones.json"), &mut incoming)
                .and_then(|data| codec::decode::<SyncTombstones>(&data).ok())
            {
                incoming.tombstones.merge(&tombstones);
            }
            for file in listing(&entry.path.join("reader"), &mut incoming) {
                if file.extension() != Some("json") {
                    continue;
                }
                let Some(contents) = read_data(&file.path, &mut incoming) else {
                    continue;
                };
                let Ok(record) = ReaderRecord::decode(&contents) else {
                    continue;
                };
                if record.edition_id != file.stem() {
                    continue;
                }
                incoming
                    .reader_records
                    .entry(record.edition_id.clone())
                    .or_default()
                    .push(record);
            }
        }
        for file in listing(&self.books_folder(), &mut incoming) {
            if file.extension() == Some("epub") && is_edition_id(file.stem()) {
                incoming.books.insert(file.stem().to_owned(), file.path);
            }
        }
        Ok(incoming)
    }

    /// Deletions other devices made that this device still holds: sessions and books, sorted. They
    /// are remembered here so nothing brings them back.
    pub fn deletions(
        &mut self,
        incoming: &Incoming,
        archive: &HistoryArchive,
    ) -> Result<(Vec<String>, Vec<String>)> {
        let local_sessions: HashSet<&str> = archive
            .all_intervals()
            .map(|i| i.session_id.as_str())
            .collect();
        let sessions: Vec<String> = incoming
            .tombstones
            .sessions
            .keys()
            .filter(|id| local_sessions.contains(id.as_str()))
            .cloned()
            .collect();
        let mut books: Vec<String> = archive
            .books
            .iter()
            .filter(|b| incoming.tombstones.covers(b))
            .map(|b| b.id.clone())
            .collect();
        books.sort();
        if self.memory.tombstones.merge(&incoming.tombstones) {
            self.save_memory()?;
        }
        Ok((sessions, books))
    }

    /// Merges every other device's journal into this one, changed or not. A journal that cannot be
    /// read or reconciled is reported and left for the next pass; the others still merge.
    pub fn merge_journals(
        &mut self,
        incoming: &Incoming,
        journal: &mut stillleaf_core::ReadingStore,
    ) -> (SyncMergeReport, Vec<String>) {
        let mut report = SyncMergeReport::default();
        let mut warnings = Vec::new();
        for (device, data) in &incoming.journals {
            let merged = journal
                .decode_archive(data)
                .and_then(|archive| journal.merge_synced(&archive, &self.memory.tombstones));
            match merged {
                Ok(merged) => {
                    report.add(&merged);
                    self.memory
                        .merged_journals
                        .insert(device.id.clone(), digest(data));
                }
                Err(error) => warnings.push(format!(
                    "{}'s journal could not be merged: {error}",
                    device.name
                )),
            }
        }
        (report, warnings)
    }

    /// Book files in the folder that this device does not have, has not declined and has not
    /// deleted, by edition id.
    pub fn missing_books(&self, incoming: &Incoming, having: &HashSet<String>) -> Vec<PathBuf> {
        incoming
            .books
            .iter()
            .filter(|(edition, _)| {
                !having.contains(*edition)
                    && !self.memory.declined_editions.contains(*edition)
                    && !self.deletion_holds(edition)
            })
            .map(|(_, path)| path.clone())
            .collect()
    }

    // MARK: - Reader state

    /// Brings each book's place, bookmarks and highlights up to date from the other devices, and
    /// works out what this device will publish for it. An edition in `busy` is open in a reader: it
    /// is published as it stands and left alone, because the reader would write over anything saved
    /// under it. Returns the editions whose saved state changed.
    ///
    /// The place's time is the state file's modification time, which is when the reader last saved.
    pub fn merge_reader_states(
        &mut self,
        incoming: &Incoming,
        editions: &[Edition],
        store: &ReaderStateStore,
        busy: &HashSet<String>,
        now: SwiftDate,
    ) -> Result<Vec<String>> {
        let mut updated = Vec::new();
        self.outgoing_records.clear();
        self.reader_warnings.clear();
        let cutoff = now.adding(-TOMBSTONE_LIFETIME);
        for edition in editions {
            let id = edition.publication.id.clone();
            let mut memo = self.memory.editions.get(&id).cloned().unwrap_or_default();
            let local_data = store.load(&edition.publication).ok().flatten();
            if let Some(contents) = local_data.as_deref().and_then(reader_sync::contents) {
                for gone in memo.bookmarks.difference(&contents.bookmarks) {
                    memo.removed_bookmarks.insert(gone.clone(), now);
                }
                for gone in memo.annotations.difference(&contents.annotations) {
                    memo.removed_annotations.insert(gone.clone(), now);
                }
                if contents.position != memo.position {
                    memo.position = contents.position.clone();
                    let saved = modified(&store.directory().join(format!("{id}.json")));
                    let saved = saved.unwrap_or(now);
                    memo.position_at = Some(if now < saved { now } else { saved });
                }
                memo.bookmarks = contents.bookmarks;
                memo.annotations = contents.annotations;
            }
            memo.removed_bookmarks.retain(|_, at| *at >= cutoff);
            memo.removed_annotations.retain(|_, at| *at >= cutoff);
            let local = local_data.map(|state| ReaderRecord {
                edition_id: id.clone(),
                state,
                position_at: memo.position_at,
                removed_bookmarks: memo.removed_bookmarks.clone(),
                removed_annotations: memo.removed_annotations.clone(),
            });
            let remotes = incoming
                .reader_records
                .get(&id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let merged = if busy.contains(&id) || remotes.is_empty() {
                None
            } else {
                reader_sync::merge(local.as_ref(), remotes, &edition.publication)
            };
            let Some(merged) = merged else {
                if let Some(local) = local {
                    self.outgoing_records.insert(id.clone(), local);
                }
                self.memory.editions.insert(id, memo);
                continue;
            };
            if merged.changed {
                // One book whose state cannot be saved must not stop the pass: the journal, the
                // deletions and every other book still have to be published.
                if let Err(error) = store.save(&merged.record.state, &edition.publication) {
                    self.reader_warnings.push(format!(
                        "{}: its place and highlights could not be updated. {error}",
                        edition.publication.title
                    ));
                    if let Some(local) = local {
                        self.outgoing_records.insert(id.clone(), local);
                    }
                    self.memory.editions.insert(id, memo);
                    continue;
                }
                updated.push(id.clone());
            }
            if let Some(contents) = reader_sync::contents(&merged.record.state) {
                memo.bookmarks = contents.bookmarks;
                memo.annotations = contents.annotations;
                memo.position = contents.position;
            }
            memo.position_at = merged.record.position_at;
            memo.removed_bookmarks = merged.record.removed_bookmarks.clone();
            memo.removed_bookmarks.retain(|_, at| *at >= cutoff);
            memo.removed_annotations = merged.record.removed_annotations.clone();
            memo.removed_annotations.retain(|_, at| *at >= cutoff);
            self.outgoing_records.insert(id.clone(), merged.record);
            self.memory.editions.insert(id, memo);
        }
        self.save_memory()?;
        Ok(updated)
    }

    // MARK: - Writing the folder

    /// Puts this device's books in the folder for the others. Returns how many were added. Copies
    /// can be large; the host may call this away from its main thread.
    pub fn offer_books(&mut self, editions: &[Edition]) -> Result<usize> {
        self.prepare_folder()?;
        let books = self.books_folder();
        fs::create_dir_all(&books)?;
        let mut added = 0;
        for edition in editions {
            let id = &edition.publication.id;
            let source = edition.directory.join("original.epub");
            let destination = books.join(format!("{id}.epub"));
            if !is_edition_id(id)
                || self.deletion_holds(id)
                || !source.exists()
                || fs::symlink_metadata(&destination).is_ok()
                || fs::symlink_metadata(icloud_stub(&destination)).is_ok()
            {
                continue;
            }
            // A name ending in .tmp is one cloud clients do not upload, so no device sees half a book.
            let partial = books.join(format!("{id}-{}.epub.tmp", self.memory.device_id));
            let _ = fs::remove_file(&partial);
            fs::copy(&source, &partial)?;
            if let Err(error) = move_without_replacing(&partial, &destination) {
                let _ = fs::remove_file(&partial);
                if fs::symlink_metadata(&destination).is_err() {
                    return Err(error.into());
                }
            }
            added += 1;
        }
        Ok(added)
    }

    /// Publishes this device's journal, deletions and reader records. Call after the merges, so what
    /// is published already includes what was just learned.
    pub fn push(
        &mut self,
        journal: &mut stillleaf_core::ReadingStore,
        now: SwiftDate,
    ) -> Result<()> {
        self.prepare_folder()?;
        let own = self.own_folder();
        let reader = own.join("reader");
        fs::create_dir_all(&reader)?;
        self.memory
            .tombstones
            .prune(now.adding(-TOMBSTONE_LIFETIME));
        let device = Device {
            id: self.memory.device_id.clone(),
            name: self.device_name.clone(),
            platform: self.platform.clone(),
            updated_at: now,
        };
        write_if_changed(&own.join("device.json"), &codec::encode(&device)?)?;
        write_if_changed(
            &own.join("tombstones.json"),
            &codec::encode(&self.memory.tombstones)?,
        )?;
        let journal_file = own.join("journal.json");
        let previous = read_own(&journal_file);
        if let Some(data) = journal.encoded_archive(previous.as_deref())? {
            write_if_changed(&journal_file, &data)?;
        }
        for (edition, record) in &self.outgoing_records {
            let data = record
                .encoded()
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            write_if_changed(&reader.join(format!("{edition}.json")), &data)?;
        }
        // A record for a book this device no longer has would keep publishing an old place.
        let mut ignored = Incoming::default();
        for file in listing(&reader, &mut ignored) {
            if file.extension() == Some("json") && !self.outgoing_records.contains_key(file.stem())
            {
                let _ = fs::remove_file(&file.path);
            }
        }
        self.memory.last_sync = Some(now);
        self.save_memory()
    }

    /// Takes this device out of the folder: its journal copy, deletions and reader records. Books
    /// stay for the others.
    pub fn remove_own_data(&self) -> Result<()> {
        let own = self.own_folder();
        if own.exists() {
            fs::remove_dir_all(own)?;
        }
        Ok(())
    }

    // MARK: - Files

    fn prepare_folder(&self) -> Result<()> {
        if !self.folder.is_dir() {
            return Err(FolderSyncError::FolderUnavailable);
        }
        let marker = self.folder.join("stillleaf-sync.json");
        if is_placeholder_path(&marker) || icloud_stub(&marker).exists() {
            request_download(&marker);
        } else if let Ok(data) = fs::read(&marker) {
            let object: Option<serde_json::Map<String, Value>> = serde_json::from_slice(&data).ok();
            let Some(object) = object
                .filter(|o| o.get("format").and_then(Value::as_str) == Some("stillleaf-sync"))
            else {
                return Err(FolderSyncError::NotASyncFolder);
            };
            // `NSNumber.intValue`.
            let Some(version) = object
                .get("version")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
            else {
                return Err(FolderSyncError::NotASyncFolder);
            };
            if version.trunc() as i64 > FORMAT_VERSION {
                return Err(FolderSyncError::NewerFormat);
            }
        } else {
            let marker_data =
                sorted_bytes(&json!({"format": "stillleaf-sync", "version": FORMAT_VERSION}));
            write_if_changed(&marker, &marker_data)?;
        }
        fs::create_dir_all(self.own_folder())?;
        Ok(())
    }

    fn save_memory(&self) -> Result<()> {
        if let Some(parent) = self
            .memory_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        write_atomic(&self.memory_path, &codec::encode(&self.memory)?)?;
        Ok(())
    }
}

/// The visible entries of a folder, sorted by name. Hidden files and `.tmp` files are skipped. A
/// file the folder's syncing has not downloaded yet (a Mac `.name.icloud` stub, or a Windows cloud
/// placeholder) is asked for and counted, and read on a later pass.
fn listing(directory: &Path, incoming: &mut Incoming) -> Vec<Entry> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names: Vec<(String, fs::DirEntry)> = entries
        .flatten()
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e)))
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let mut result = Vec::new();
    for (name, entry) in names {
        let path = entry.path();
        if name.starts_with('.') && name.ends_with(".icloud") {
            let real = &name[1..name.len() - ".icloud".len()];
            request_download(&directory.join(real));
            incoming.waiting_for_download += 1;
            continue;
        }
        if name.starts_with('.') || name.ends_with(".tmp") {
            continue;
        }
        let Ok(own) = entry.metadata() else {
            continue;
        };
        if is_cloud_placeholder(&own) {
            request_download(&path);
            incoming.waiting_for_download += 1;
            continue;
        }
        // Links are followed, as `fileExists(atPath:isDirectory:)` does.
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        result.push(Entry {
            path,
            name,
            is_dir: metadata.is_dir(),
        });
    }
    result
}

/// A file's bytes, or `None` when it is missing, too large or still waiting to be downloaded.
fn read_data(path: &Path, incoming: &mut Incoming) -> Option<Vec<u8>> {
    if icloud_stub(path).exists() || is_placeholder_path(path) {
        request_download(path);
        incoming.waiting_for_download += 1;
        return None;
    }
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAXIMUM_READ_BYTES {
        return None;
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAXIMUM_READ_BYTES + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() as u64 <= MAXIMUM_READ_BYTES).then_some(data)
}
