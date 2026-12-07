//! The journal store: a port of `Sources/BooksCore/ReadingStore.swift` on the Mac's SQLite schema.
//!
//! The database file is interchangeable with the Mac's: the same seven tables, each payload the
//! base64 text of the sorted-key JSON row, `user_version` 1, the same indexes and PRAGMAs. Rows are
//! read back `ORDER BY rowid`, so the order things were recorded in is the order corrections apply.
//!
//! Not ported: `restrictOwnedDatabasePermissions` (POSIX mode 0600 on the database, its WAL and
//! shared-memory files, and backups) has no Windows counterpart here and is a no-op; the profile
//! directory's ACL is what protects the journal on Windows.

mod cache;
pub mod csv;
mod files;
pub mod tombstones;
pub mod validation;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{backup::Backup, backup::StepResult, params, Connection, OpenFlags, Params};
use serde::{de::DeserializeOwned, Serialize};

use crate::codec;
use crate::date::SwiftDate;
use crate::models::*;

use cache::{
    decode_payload, payload_bytes, read_archive, read_rows, with_shared_cache, DecodedRowCache, Row,
};
pub use tombstones::{SyncMergeReport, SyncTombstones};
use validation::*;

/// The Mac's `ReadingStoreError`, with the same messages. `Io` and `Json` stand for the Foundation
/// errors (`CocoaError`, `DecodingError`/`EncodingError`) Swift lets through unwrapped.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReadingStoreError {
    #[error("SQLite error: {0}")]
    Sqlite(String),
    #[error("Invalid reading history: {0}")]
    InvalidData(String),
    #[error("Reading history conflict: {0}")]
    Conflict(String),
    #[error("File error: {0}")]
    Io(String),
    #[error("Unreadable reading history JSON: {0}")]
    Json(String),
}

impl From<rusqlite::Error> for ReadingStoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::SqliteFailure(_, Some(message)) => ReadingStoreError::Sqlite(message),
            other => ReadingStoreError::Sqlite(other.to_string()),
        }
    }
}

impl From<std::io::Error> for ReadingStoreError {
    fn from(error: std::io::Error) -> Self {
        ReadingStoreError::Io(error.to_string())
    }
}

impl From<serde_json::Error> for ReadingStoreError {
    fn from(error: serde_json::Error) -> Self {
        ReadingStoreError::Json(error.to_string())
    }
}

type Result<T> = std::result::Result<T, ReadingStoreError>;

/// Everything one manual "Add reading time" entry saves (`ManualEntryRecords`).
#[derive(Clone, Debug, PartialEq)]
pub struct ManualEntryRecords {
    pub interval: ReadingInterval,
    pub events: Vec<AuditEvent>,
    pub progress: Option<ProgressObservation>,
}

/// The `detail` of a `bookMetadataObserved` event.
#[derive(Serialize)]
struct BookObservation<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    previous: Option<&'a BookRecord>,
    current: &'a BookRecord,
}

const SCHEMA: [&str; 11] = [
    "CREATE TABLE books (id TEXT PRIMARY KEY NOT NULL, payload BLOB NOT NULL)",
    "CREATE TABLE intervals (id TEXT PRIMARY KEY NOT NULL, session_id TEXT NOT NULL, book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE, start REAL NOT NULL, end REAL NOT NULL, payload BLOB NOT NULL)",
    "CREATE INDEX intervals_session ON intervals(session_id)",
    "CREATE INDEX intervals_time ON intervals(start, end)",
    "CREATE TABLE corrections (id TEXT PRIMARY KEY NOT NULL, payload BLOB NOT NULL)",
    "CREATE TABLE goals (id TEXT PRIMARY KEY NOT NULL, payload BLOB NOT NULL)",
    "CREATE TABLE events (id TEXT PRIMARY KEY NOT NULL, book_id TEXT, session_id TEXT, date REAL NOT NULL, payload BLOB NOT NULL)",
    "CREATE INDEX events_session ON events(session_id)",
    "CREATE TABLE progress (id TEXT PRIMARY KEY NOT NULL, book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE, date REAL NOT NULL, payload BLOB NOT NULL)",
    "CREATE TABLE merges (id TEXT PRIMARY KEY NOT NULL, source_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE, target_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE, date REAL NOT NULL, payload BLOB NOT NULL)",
    "PRAGMA user_version = 1",
];

const CSV_FILES: [&str; 7] = [
    "intervals.csv",
    "effective_intervals.csv",
    "books.csv",
    "goals.csv",
    "corrections.csv",
    "events.csv",
    "progress.csv",
];

/// Prepares, binds and steps a statement to completion, ignoring any rows (PRAGMAs return some).
pub(crate) fn run<P: Params>(conn: &Connection, sql: &str, params: P) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query(params)?;
    while rows.next()?.is_some() {}
    Ok(())
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    Ok(codec::encode(value)?)
}

fn encode_base64<T: Serialize>(value: &T) -> Result<String> {
    Ok(STANDARD.encode(encode(value)?))
}

fn canonicalized<T: Serialize + DeserializeOwned>(value: &T) -> Result<T> {
    Ok(codec::canonicalized(value)?)
}

fn canonically_equal<T: Serialize>(lhs: &T, rhs: &T) -> Result<bool> {
    Ok(codec::canonically_equal(lhs, rhs)?)
}

fn open_flags(read_only: bool) -> OpenFlags {
    let access = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_READ_WRITE
    };
    access | OpenFlags::SQLITE_OPEN_FULL_MUTEX
}

fn sqlite_message(error: rusqlite::Error) -> String {
    match ReadingStoreError::from(error) {
        ReadingStoreError::Sqlite(message) => message,
        other => other.to_string(),
    }
}

pub struct ReadingStore {
    conn: Connection,
    path: PathBuf,
    row_cache: DecodedRowCache,
    effective_cache: Option<Vec<ReadingInterval>>,
    interval_id_cache: Option<HashSet<String>>,
    page_source_ends: Option<PageSources>,
}

impl ReadingStore {
    /// Opens (creating if needed) the journal at `path`, creating its directory, and migrates it.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open_with_flags(&path, open_flags(false))?;
        conn.busy_timeout(Duration::from_millis(5_000))?;
        run(&conn, "PRAGMA foreign_keys = ON", [])?;
        run(&conn, "PRAGMA secure_delete = ON", [])?;
        run(&conn, "PRAGMA journal_mode = WAL", [])?;
        run(&conn, "PRAGMA synchronous = FULL", [])?;
        let mut store = ReadingStore {
            conn,
            path,
            row_cache: DecodedRowCache::default(),
            effective_cache: None,
            interval_id_cache: None,
            page_source_ends: None,
        };
        store.migrate()?;
        store.restrict_owned_database_permissions();
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Opens a short-lived read-only connection and reads all tables in one WAL snapshot.
    /// Never shares a store's connection or effective-interval caches.
    pub fn read_snapshot(path: impl AsRef<Path>) -> Result<(HistoryArchive, Vec<ReadingInterval>)> {
        let path = path.as_ref();
        let db = Connection::open_with_flags(path, open_flags(true))?;
        db.busy_timeout(Duration::from_millis(5_000))?;
        run(&db, "BEGIN", [])?;
        let result = with_shared_cache(path, |cache| read_archive(&db, Some(cache)));
        let _ = run(&db, "ROLLBACK", []);
        let archive = result?;
        let intervals = effective_intervals(&archive)?;
        Ok((archive, intervals))
    }

    /// Every row, in the order it was recorded. `exported_at` is now.
    pub fn archive(&mut self) -> Result<HistoryArchive> {
        read_archive(&self.conn, Some(&mut self.row_cache))
    }

    /// Recorded intervals with all corrections applied, sorted by (start, end, id).
    pub fn effective_intervals(&mut self) -> Result<Vec<ReadingInterval>> {
        self.ensure_effective_cache()?;
        Ok(self.effective_cache.clone().unwrap_or_default())
    }

    fn ensure_effective_cache(&mut self) -> Result<()> {
        if self.effective_cache.is_some() {
            return Ok(());
        }
        let snapshot = self.archive()?;
        let intervals = effective_intervals(&snapshot)?;
        self.effective_cache = Some(intervals);
        self.index_page_sources(snapshot.all_intervals());
        self.interval_id_cache = Some(snapshot.all_intervals().map(|i| i.id.clone()).collect());
        Ok(())
    }

    // MARK: - Caches

    fn index_page_sources<'a>(&mut self, intervals: impl IntoIterator<Item = &'a ReadingInterval>) {
        self.page_source_ends = Some(PageSources::new());
        for interval in intervals {
            self.cache_page_source(interval);
        }
    }

    fn cache_page_source(&mut self, interval: &ReadingInterval) {
        let Some(sources) = self.page_source_ends.as_mut() else {
            return;
        };
        if interval.mode != ReadingMode::Automatic && interval.mode != ReadingMode::Manual {
            return;
        }
        sources
            .entry((interval.book_id.clone(), interval.session_id.clone()))
            .or_default()
            .push((interval.end, interval.mode));
    }

    fn invalidate_caches(&mut self) {
        self.effective_cache = None;
        self.interval_id_cache = None;
        self.page_source_ends = None;
    }

    /// Rebuilds every interval cache from a journal known to be what the database now holds.
    fn adopt(&mut self, archive: &HistoryArchive) -> Result<()> {
        self.index_page_sources(archive.all_intervals());
        self.effective_cache = Some(effective_intervals(archive)?);
        self.interval_id_cache = Some(archive.all_intervals().map(|i| i.id.clone()).collect());
        Ok(())
    }

    fn page_event_has_source_interval(&mut self, event: &AuditEvent) -> Result<bool> {
        if self.page_source_ends.is_none() {
            let originals: Vec<ReadingInterval> = read_rows(&self.conn, None)?;
            let corrections: Vec<IntervalCorrection> = read_rows(&self.conn, None)?;
            self.index_page_sources(
                originals
                    .iter()
                    .chain(corrections.iter().flat_map(|c| c.replacements.iter())),
            );
        }
        let (Some(book_id), Some(session_id)) = (&event.book_id, &event.session_id) else {
            return Ok(false);
        };
        Ok(self
            .page_source_ends
            .as_ref()
            .and_then(|sources| sources.get(&(book_id.clone(), session_id.clone())))
            .is_some_and(|ends| {
                ends.iter().any(|(end, mode)| {
                    mode_hosts(*mode, event) && event.date.since(*end).abs() <= 0.001
                })
            }))
    }

    // MARK: - Books

    pub fn save_book(&mut self, book: &BookRecord) -> Result<()> {
        validate_book(book)?;
        if let Some(existing) = self.decoded_row::<BookRecord>(&book.id)? {
            if substantive_book(&existing) == substantive_book(book) {
                return Ok(());
            }
        }
        self.transaction(|store| store.write_book(book))
    }

    /// Upserts a book and records what changed. Callers hold the transaction.
    fn write_book(&mut self, book: &BookRecord) -> Result<()> {
        let existing = self.decoded_row::<BookRecord>(&book.id)?;
        self.upsert_book(book)?;
        self.record_book_observation(existing.as_ref(), book)
    }

    fn record_book_observation(
        &mut self,
        previous: Option<&BookRecord>,
        book: &BookRecord,
    ) -> Result<()> {
        let detail = String::from_utf8(encode(&BookObservation {
            previous,
            current: book,
        })?)
        .map_err(|e| ReadingStoreError::Json(e.to_string()))?;
        let mut event = AuditEvent::new(book.observed_at, "bookMetadataObserved", detail);
        event.book_id = Some(book.id.clone());
        self.insert_unique(&event)
    }

    /// Saves a manual time and/or pages entry together with its book. All or nothing: a rejected
    /// entry leaves neither the book, the interval nor the evidence behind.
    pub fn save_manual_entry(
        &mut self,
        book: &BookRecord,
        records: &ManualEntryRecords,
    ) -> Result<()> {
        validate_book(book)?;
        let interval = &records.interval;
        let belongs = interval.book_id == book.id
            && interval.mode == ReadingMode::Manual
            && records.events.iter().all(|e| {
                e.book_id.as_deref() == Some(book.id.as_str())
                    && e.session_id.as_deref() == Some(interval.session_id.as_str())
            })
            && records
                .progress
                .as_ref()
                .is_none_or(|p| p.book_id == book.id);
        if !belongs {
            return Err(ReadingStoreError::InvalidData(
                "manual entry evidence must belong to this book and session".into(),
            ));
        }
        let result = self.transaction(|store| {
            match store.decoded_row::<BookRecord>(&book.id)? {
                Some(existing) if substantive_book(&existing) == substantive_book(book) => {}
                _ => store.write_book(book)?,
            }
            store.append_interval(&records.interval)?;
            for event in &records.events {
                store.append_event(event)?;
            }
            if let Some(progress) = &records.progress {
                store.append_progress(progress)?;
            }
            Ok(())
        });
        self.invalidate_caches();
        result
    }

    // MARK: - Rows

    pub fn append_interval(&mut self, interval: &ReadingInterval) -> Result<()> {
        let canonical: ReadingInterval = canonicalized(interval)?;
        if let Some(existing) = self.decoded_row::<ReadingInterval>(&canonical.id)? {
            if !canonically_equal(&existing, &canonical)? {
                return Err(ReadingStoreError::Conflict(format!(
                    "interval id {} already exists",
                    canonical.id
                )));
            }
            return Ok(());
        }
        let insertion = self.validate_effective_insertion(&canonical)?;
        self.insert_row(&canonical)?;
        self.record_inserted_interval(canonical, insertion);
        Ok(())
    }

    fn record_inserted_interval(&mut self, interval: ReadingInterval, insertion: usize) {
        if let Some(ids) = self.interval_id_cache.as_mut() {
            ids.insert(interval.id.clone());
        }
        self.cache_page_source(&interval);
        if let Some(effective) = self.effective_cache.as_mut() {
            effective.insert(insertion, interval);
        }
    }

    pub fn append_event(&mut self, event: &AuditEvent) -> Result<()> {
        validate_event(event)?;
        if event.is_typed() {
            let known = match &event.book_id {
                Some(book_id) => self.decoded_row::<BookRecord>(book_id)?.is_some(),
                None => false,
            };
            if !known {
                return Err(ReadingStoreError::InvalidData(
                    "typed event refers to an unknown book".into(),
                ));
            }
        }
        if event.is_page_event() && !self.page_event_has_source_interval(event)? {
            return Err(ReadingStoreError::InvalidData(
                "page event does not belong to a recorded session interval".into(),
            ));
        }
        self.insert_unique(event)
    }

    pub fn append_progress(&mut self, observation: &ProgressObservation) -> Result<()> {
        if !valid_progress(observation) {
            return Err(ReadingStoreError::InvalidData(
                "progress fraction must be between zero and one".into(),
            ));
        }
        self.insert_unique(observation)
    }

    /// Atomically saves position plus an optional independently measured listening interval.
    pub fn save_audiobook(
        &mut self,
        book: &BookRecord,
        progress: &ProgressObservation,
        interval: Option<&ReadingInterval>,
    ) -> Result<()> {
        validate_book(book)?;
        let belongs = book.resolved_format() == BookFormat::Audiobook
            && progress.book_id == book.id
            && progress.audio.is_some()
            && interval.is_none_or(|i| {
                i.book_id == book.id
                    && progress.session_id.as_deref() == Some(i.session_id.as_str())
            });
        if !belongs {
            return Err(ReadingStoreError::InvalidData(
                "audiobook evidence must belong to this book and session".into(),
            ));
        }
        // append_interval updates the in-memory caches before the transaction commits.
        // Invalidate on success AND rollback so failed progress cannot leave phantom time.
        let result = self.transaction(|store| {
            store.upsert_book(book)?;
            if let Some(interval) = interval {
                store.append_interval(interval)?;
            }
            store.append_progress(progress)?;
            if let Some(interval) = interval.filter(|i| i.mode == ReadingMode::Manual) {
                if progress.source == "manual-audio" {
                    let mut event = AuditEvent::new(
                        progress.observed_at,
                        "manualAddition",
                        "User-entered listening time; content position recorded separately.",
                    );
                    event.book_id = Some(book.id.clone());
                    event.session_id = Some(interval.session_id.clone());
                    store.append_event(&event)?;
                }
            }
            Ok(())
        });
        self.invalidate_caches();
        result
    }

    pub fn set_goal(&mut self, goal: &GoalChange) -> Result<()> {
        if !valid_goal(goal) {
            return Err(ReadingStoreError::InvalidData(
                "goal has an invalid day or duration".into(),
            ));
        }
        self.insert_unique(goal)
    }

    /// Daily and yearly settings share one save action; neither should survive a failed pair.
    pub fn set_reading_goals(
        &mut self,
        daily: Option<&GoalChange>,
        annual: Option<&AuditEvent>,
        calendar_change: Option<&AuditEvent>,
    ) -> Result<()> {
        if annual.is_some_and(|a| a.kind != "annualGoalChanged") {
            return Err(ReadingStoreError::InvalidData(
                "annual goal settings require annual-goal evidence".into(),
            ));
        }
        if calendar_change
            .is_some_and(|c| c.kind != "calendarTimezoneChanged" || !valid_time_zone(&c.detail))
        {
            return Err(ReadingStoreError::InvalidData(
                "calendar settings require a valid time zone".into(),
            ));
        }
        if daily.is_none() && annual.is_none() && calendar_change.is_none() {
            return Ok(());
        }
        self.transaction(|store| {
            if let Some(daily) = daily {
                store.set_goal(daily)?;
            }
            if let Some(annual) = annual {
                store.append_event(annual)?;
            }
            if let Some(change) = calendar_change {
                store.append_event(change)?;
            }
            Ok(())
        })
    }

    pub fn correct(&mut self, correction: &IntervalCorrection) -> Result<()> {
        let canonical: IntervalCorrection = canonicalized(correction)?;
        let mut prospective = self.archive()?;
        if let Some(existing) = prospective
            .corrections
            .iter()
            .find(|c| c.id == canonical.id)
        {
            if !canonically_equal(existing, &canonical)? {
                return Err(ReadingStoreError::Conflict(format!(
                    "correction id {} already exists",
                    canonical.id
                )));
            }
            return Ok(());
        }
        prospective.corrections.push(canonical.clone());
        validate(&prospective)?;
        self.insert_unique(&canonical)?;
        self.adopt(&prospective)
    }

    pub fn merge(&mut self, merge: &BookMerge) -> Result<()> {
        if merge.source_id == merge.target_id || !valid_date(merge.date) {
            return Err(ReadingStoreError::InvalidData(
                "a book cannot be merged into itself or use an invalid date".into(),
            ));
        }
        let mut snapshot = self.archive()?;
        let ids: HashSet<&str> = snapshot.books.iter().map(|b| b.id.as_str()).collect();
        if !ids.contains(merge.source_id.as_str()) || !ids.contains(merge.target_id.as_str()) {
            return Err(ReadingStoreError::InvalidData(
                "merge refers to an unknown book".into(),
            ));
        }
        snapshot.merges.push(merge.clone());
        validate(&snapshot)?;
        self.insert_unique(merge)
    }

    // MARK: - Deletion

    pub fn delete_session(&mut self, session_id: &str) -> Result<()> {
        if session_id.is_empty() {
            return Ok(());
        }
        self.transaction(|store| {
            let snapshot = store.archive()?;
            store.materialize_deletion(&snapshot, |i| i.session_id == session_id)?;
            run(
                &store.conn,
                "DELETE FROM events WHERE session_id = ?",
                [session_id],
            )?;
            let after = store.archive()?;
            validate(&after)
        })?;
        self.invalidate_caches();
        self.purge_deleted_pages()
    }

    pub fn delete_book(&mut self, book_id: &str) -> Result<()> {
        if book_id.is_empty() {
            return Ok(());
        }
        self.transaction(|store| {
            let snapshot = store.archive()?;
            store.materialize_deletion(&snapshot, |i| i.book_id == book_id)?;
            run(
                &store.conn,
                "DELETE FROM events WHERE book_id = ?",
                [book_id],
            )?;
            run(
                &store.conn,
                "DELETE FROM progress WHERE book_id = ?",
                [book_id],
            )?;
            run(
                &store.conn,
                "DELETE FROM merges WHERE source_id = ? OR target_id = ?",
                [book_id, book_id],
            )?;
            run(&store.conn, "DELETE FROM books WHERE id = ?", [book_id])?;
            let after = store.archive()?;
            validate(&after)
        })?;
        self.invalidate_caches();
        self.purge_deleted_pages()
    }

    pub fn delete_all(&mut self) -> Result<()> {
        self.transaction(|store| store.clear_all())?;
        self.effective_cache = Some(Vec::new());
        self.page_source_ends = Some(PageSources::new());
        self.interval_id_cache = Some(HashSet::new());
        self.purge_deleted_pages()
    }

    /// Privacy deletion is allowed to rewrite the affected correction lineage. Materializing its
    /// surviving effective intervals prevents either resurrection of an original or loss of a sibling
    /// produced by the same split, while unrelated correction chains stay intact.
    fn materialize_deletion(
        &mut self,
        snapshot: &HistoryArchive,
        matches: impl Fn(&ReadingInterval) -> bool,
    ) -> Result<()> {
        let mut component: HashSet<String> = snapshot
            .all_intervals()
            .filter(|i| matches(i))
            .map(|i| i.id.clone())
            .collect();
        let mut affected: HashSet<String> = HashSet::new();
        let mut changed = true;
        while changed {
            changed = false;
            for correction in &snapshot.corrections {
                if affected.contains(&correction.id) {
                    continue;
                }
                let members: Vec<&String> = correction
                    .original_ids
                    .iter()
                    .chain(correction.replacements.iter().map(|r| &r.id))
                    .collect();
                if members.iter().any(|id| component.contains(*id)) {
                    affected.insert(correction.id.clone());
                    let before = component.len();
                    component.extend(members.into_iter().cloned());
                    changed = changed || component.len() != before;
                }
            }
        }
        let survivors: Vec<ReadingInterval> = effective_intervals(snapshot)?
            .into_iter()
            .filter(|i| component.contains(&i.id) && !matches(i))
            .collect();
        for id in &affected {
            run(&self.conn, "DELETE FROM corrections WHERE id = ?", [id])?;
        }
        for id in &component {
            run(&self.conn, "DELETE FROM intervals WHERE id = ?", [id])?;
        }
        for survivor in &survivors {
            self.insert_row(survivor)?;
        }
        Ok(())
    }

    /// Secure-deleted pages are overwritten; the checkpoint and vacuum also clear them from the WAL
    /// and the free list.
    fn purge_deleted_pages(&mut self) -> Result<()> {
        run(&self.conn, "PRAGMA wal_checkpoint(TRUNCATE)", [])?;
        run(&self.conn, "VACUUM", [])?;
        self.restrict_owned_database_permissions();
        Ok(())
    }

    /// The Mac sets POSIX mode 0600 on the database files here. Windows has no equivalent bits; the
    /// files inherit the per-user profile directory's ACL.
    fn restrict_owned_database_permissions(&self) {}

    // MARK: - JSON

    pub fn export_json(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        self.reject_owned_database_path(path)?;
        let data = encode(&self.archive()?)?;
        files::write_atomic(path, &data)?;
        Ok(())
    }

    /// Adds an exported journal to this one. Strict: any row that conflicts refuses the whole file.
    pub fn import_json(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let data = fs::read(path)?;
        let imported: HistoryArchive = codec::decode(&data)?;
        if imported.version != SCHEMA_VERSION {
            return Err(ReadingStoreError::InvalidData(format!(
                "unsupported archive version {}",
                imported.version
            )));
        }
        validate(&imported)?;
        let existing = self.archive()?;
        let combined = merged(&existing, &imported)?;
        validate(&combined)?;
        self.transaction(|store| store.insert_archive(&imported, true))?;
        self.adopt(&combined)
    }

    // MARK: - Sync

    /// Reads a journal file another device published for sync (the format `export_json` writes).
    pub fn decode_archive(&self, data: &[u8]) -> Result<HistoryArchive> {
        let archive: HistoryArchive = codec::decode(data)?;
        if archive.version != SCHEMA_VERSION {
            return Err(ReadingStoreError::InvalidData(format!(
                "unsupported archive version {}",
                archive.version
            )));
        }
        validate(&archive)?;
        Ok(archive)
    }

    /// The journal in the JSON export format, for publishing to sync. `None` when `previous` already
    /// holds the same rows, so a device with nothing new does not rewrite its file.
    pub fn encoded_archive(&mut self, unless_same_as: Option<&[u8]>) -> Result<Option<Vec<u8>>> {
        let snapshot = self.archive()?;
        if let Some(Ok(mut old)) = unless_same_as.map(codec::decode::<HistoryArchive>) {
            old.exported_at = snapshot.exported_at;
            if old == snapshot {
                return Ok(None);
            }
        }
        Ok(Some(encode(&snapshot)?))
    }

    /// Merges another device's journal for sync. `import_json` refuses an archive that conflicts with
    /// this journal; this takes everything that fits and leaves the rest out:
    /// - anything `tombstones` cover is ignored, so a deletion made here is not undone;
    /// - a book already here keeps this device's record (cover and audio file paths belong to a device);
    /// - a session that overlaps reading already recorded here is left out whole;
    /// - an edit to a session this device has edited differently is left out.
    pub fn merge_synced(
        &mut self,
        incoming: &HistoryArchive,
        tombstones: &SyncTombstones,
    ) -> Result<SyncMergeReport> {
        if incoming.version != SCHEMA_VERSION {
            return Err(ReadingStoreError::InvalidData(format!(
                "unsupported archive version {}",
                incoming.version
            )));
        }
        let mut report = SyncMergeReport::default();
        let existing = self.archive()?;
        let mut candidate = tombstones.filtering(incoming);

        // Only rows this journal does not have yet. An id it already has keeps the local row.
        let local_books: HashSet<&str> = existing.books.iter().map(|b| b.id.as_str()).collect();
        candidate.books = std::mem::take(&mut candidate.books)
            .into_iter()
            .filter(|b| !local_books.contains(b.id.as_str()))
            .map(|mut book| {
                book.cover_path = None;
                book.cover_source = None;
                book.audio_file_name = None;
                book
            })
            .collect();
        fn fresh<T: Row>(rows: Vec<T>, local: &[T]) -> Vec<T> {
            let known: HashSet<&str> = local.iter().map(Row::row_id).collect();
            rows.into_iter()
                .filter(|row| !known.contains(row.row_id()))
                .collect()
        }
        let known_intervals: HashSet<String> =
            existing.all_intervals().map(|i| i.id.clone()).collect();
        candidate
            .intervals
            .retain(|i| !known_intervals.contains(&i.id));
        candidate.corrections = fresh(
            std::mem::take(&mut candidate.corrections),
            &existing.corrections,
        );
        candidate.goals = fresh(std::mem::take(&mut candidate.goals), &existing.goals);
        candidate.events = fresh(std::mem::take(&mut candidate.events), &existing.events);
        candidate.progress = fresh(std::mem::take(&mut candidate.progress), &existing.progress);
        candidate.merges = fresh(std::mem::take(&mut candidate.merges), &existing.merges);

        // Leave out what cannot sit beside the local journal, a little at a time, until the rest fits.
        let mut rounds = 0;
        loop {
            rounds += 1;
            if rounds > 64 {
                return Err(ReadingStoreError::Conflict(
                    "the other device's journal could not be reconciled with this one".into(),
                ));
            }
            let combined = merged(&existing, &candidate)?;
            let effective: Vec<ReadingInterval> = match effective_intervals(&combined) {
                Ok(intervals) => intervals
                    .into_iter()
                    .filter(|i| !is_page_marker(i))
                    .collect(),
                Err(error) => {
                    // Both devices edited the same session. This device's edit stands.
                    if candidate.corrections.is_empty() {
                        return Err(error);
                    }
                    report.skipped_corrections += candidate.corrections.len();
                    candidate.corrections.clear();
                    continue;
                }
            };
            let mut clashing = BTreeSet::new();
            for pair in effective
                .windows(2)
                .filter(|pair| pair[0].end > pair[1].start)
            {
                // The newcomer gives way; of two newcomers, the later one.
                let newcomer = if known_intervals.contains(&pair[1].id) {
                    &pair[0]
                } else {
                    &pair[1]
                };
                if !known_intervals.contains(&newcomer.id) {
                    clashing.insert(newcomer.session_id.clone());
                }
            }
            if clashing.is_empty() {
                break;
            }
            report.skipped_sessions.extend(clashing.iter().cloned());
            let mut left_out = SyncTombstones::default();
            for session in &clashing {
                left_out.delete_session(session, SwiftDate::distant_future());
            }
            candidate = left_out.filtering(&candidate);
        }

        // Page events need the session interval they were recorded in, and typed rows need their book.
        let after_skips = merged(&existing, &candidate)?;
        let books: HashSet<&str> = after_skips.books.iter().map(|b| b.id.as_str()).collect();
        let sources = page_source_index(after_skips.all_intervals());
        candidate.events.retain(|event| {
            if event.is_typed() && !event.book_id.as_deref().is_some_and(|b| books.contains(b)) {
                return false;
            }
            !(event.is_page_event() && !page_event_has_source_interval(event, &sources))
        });
        candidate
            .progress
            .retain(|p| books.contains(p.book_id.as_str()));
        candidate.merges.retain(|m| {
            books.contains(m.source_id.as_str()) && books.contains(m.target_id.as_str())
        });

        let combined = merged(&existing, &candidate)?;
        validate(&combined)?;
        self.transaction(|store| store.insert_archive(&candidate, true))?;
        self.adopt(&combined)?;
        report.added_intervals = candidate.intervals.len()
            + candidate
                .corrections
                .iter()
                .map(|c| c.replacements.len())
                .sum::<usize>();
        report.added_books = candidate.books.len();
        report.added_events = candidate.events.len()
            + candidate.progress.len()
            + candidate.goals.len()
            + candidate.merges.len();
        Ok(report)
    }

    // MARK: - CSV

    /// Writes `intervals.csv`, `effective_intervals.csv`, `books.csv`, `goals.csv`, `corrections.csv`,
    /// `events.csv` and `progress.csv` into `directory`.
    pub fn export_csv(&mut self, directory: impl AsRef<Path>) -> Result<()> {
        use self::csv::*;
        let directory = directory.as_ref();
        fs::create_dir_all(directory)?;
        for name in CSV_FILES {
            self.reject_owned_database_path(&directory.join(name))?;
        }
        let write = |name: &str, header: &[&str], rows: &[Vec<String>]| -> Result<()> {
            Ok(files::write_atomic(
                &directory.join(name),
                csv_text(header, rows).as_bytes(),
            )?)
        };
        let interval_row = |interval: &ReadingInterval| {
            vec![
                interval.id.clone(),
                interval.session_id.clone(),
                interval.book_id.clone(),
                iso8601(interval.start),
                iso8601(interval.end),
                swift_double(interval.duration),
                interval.timezone_id.clone(),
                interval.mode.as_str().to_owned(),
                interval.disposition.as_str().to_owned(),
                interval.audio_session_id.clone().unwrap_or_default(),
            ]
        };
        let snapshot = self.archive()?;
        write(
            "intervals.csv",
            &INTERVAL_HEADER,
            &snapshot
                .intervals
                .iter()
                .map(interval_row)
                .collect::<Vec<_>>(),
        )?;

        let book_rows: Vec<Vec<String>> = snapshot
            .books
            .iter()
            .map(|book| {
                vec![
                    book.id.clone(),
                    book.title.clone(),
                    book.author.clone().unwrap_or_default(),
                    book.source.clone(),
                    iso8601(book.observed_at),
                    book.cover_path.clone().unwrap_or_default(),
                    book.cover_source.clone().unwrap_or_default(),
                    book.tracking_excluded.to_string(),
                    book.sharing_excluded.to_string(),
                    book.resolved_format().as_str().to_owned(),
                    book.audio_file_name.clone().unwrap_or_default(),
                ]
            })
            .collect();
        write("books.csv", &BOOK_HEADER, &book_rows)?;

        let goal_rows: Vec<Vec<String>> = snapshot
            .goals
            .iter()
            .map(|goal| {
                vec![
                    goal.id.clone(),
                    goal.effective_day.clone(),
                    swift_double(goal.minutes),
                    goal.pages.map(swift_double).unwrap_or_default(),
                    goal.primary_unit
                        .map(|u| u.as_str().to_owned())
                        .unwrap_or_default(),
                    iso8601(goal.created_at),
                ]
            })
            .collect();
        write("goals.csv", &GOAL_HEADER, &goal_rows)?;

        let effective = self.effective_intervals()?;
        write(
            "effective_intervals.csv",
            &INTERVAL_HEADER,
            &effective.iter().map(interval_row).collect::<Vec<_>>(),
        )?;

        let correction_rows: Vec<Vec<String>> = snapshot
            .corrections
            .iter()
            .map(|correction| {
                vec![
                    correction.id.clone(),
                    iso8601(correction.created_at),
                    correction.original_ids.join("|"),
                    correction
                        .replacements
                        .iter()
                        .map(|r| r.id.as_str())
                        .collect::<Vec<_>>()
                        .join("|"),
                    correction.reason.clone(),
                ]
            })
            .collect();
        write("corrections.csv", &CORRECTION_HEADER, &correction_rows)?;

        write(
            "events.csv",
            &EVENT_HEADER,
            &snapshot.events.iter().map(event_row).collect::<Vec<_>>(),
        )?;

        let progress_rows: Vec<Vec<String>> = snapshot
            .progress
            .iter()
            .map(|observation| {
                vec![
                    observation.id.clone(),
                    observation.book_id.clone(),
                    iso8601(observation.observed_at),
                    observation.page.map(|p| p.to_string()).unwrap_or_default(),
                    observation
                        .total_pages
                        .map(|p| p.to_string())
                        .unwrap_or_default(),
                    observation.fraction.map(swift_double).unwrap_or_default(),
                    observation.location.clone().unwrap_or_default(),
                    observation.source.clone(),
                    observation.reliable.to_string(),
                    observation
                        .audio
                        .as_ref()
                        .map(|a| swift_double(a.position_seconds))
                        .unwrap_or_default(),
                    observation
                        .audio
                        .as_ref()
                        .map(|a| swift_double(a.duration_seconds))
                        .unwrap_or_default(),
                    observation.session_id.clone().unwrap_or_default(),
                ]
            })
            .collect();
        write("progress.csv", &PROGRESS_HEADER, &progress_rows)
    }

    // MARK: - Backup

    /// A consistent copy of the database (SQLite online backup) in rollback-journal mode.
    pub fn backup(&mut self, destination: impl AsRef<Path>) -> Result<()> {
        let destination = destination.as_ref();
        self.reject_owned_database_path(destination)?;
        let temporary = files::temporary_sibling(destination);
        if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let result = self
            .backup_database(&temporary)
            .and_then(|()| Ok(fs::rename(&temporary, destination)?));
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn backup_database(&self, destination: &Path) -> Result<()> {
        let mut target =
            Connection::open_with_flags(destination, open_flags(false)).map_err(|error| {
                let code = match &error {
                    rusqlite::Error::SqliteFailure(failure, _) => failure.extended_code,
                    _ => -1,
                };
                ReadingStoreError::Sqlite(format!(
                    "could not create backup at {}: {} ({code})",
                    destination.display(),
                    sqlite_message(error)
                ))
            })?;
        {
            let backup = Backup::new(&self.conn, &mut target)?;
            let step = backup.step(-1).map_err(|e| {
                ReadingStoreError::Sqlite(format!("backup step: {}", sqlite_message(e)))
            })?;
            if step != StepResult::Done {
                return Err(ReadingStoreError::Sqlite(format!("backup step {step:?}")));
            }
        }
        run(&target, "PRAGMA journal_mode=DELETE", [])
            .map_err(|e| ReadingStoreError::Sqlite(sqlite_message(e)))?;
        Ok(())
    }

    /// Replaces the journal with a backup, after checking the backup's integrity, schema version and
    /// rules. All or nothing.
    pub fn restore(&mut self, source: impl AsRef<Path>) -> Result<()> {
        let source = source.as_ref();
        self.reject_owned_database_path(source)?;
        let restored = {
            let source_db = Connection::open_with_flags(source, open_flags(true))
                .map_err(|e| ReadingStoreError::InvalidData(sqlite_message(e)))?;
            let integrity: String =
                source_db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
            if integrity != "ok" {
                return Err(ReadingStoreError::InvalidData(
                    "backup failed SQLite integrity check".into(),
                ));
            }
            let version: i64 = source_db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            if version != SCHEMA_VERSION {
                return Err(ReadingStoreError::InvalidData(format!(
                    "unsupported backup schema version {version}"
                )));
            }
            read_archive(&source_db, None)?
        };
        validate(&restored)?;
        self.transaction(|store| {
            store.clear_all()?;
            store.insert_archive(&restored, false)
        })?;
        self.adopt(&restored)?;
        self.purge_deleted_pages()?;
        self.restrict_owned_database_permissions();
        Ok(())
    }

    /// Used by the tracking engine so a checkpoint fragment and its recovery marker commit together.
    #[allow(dead_code)] // The tracking engine is ported separately.
    pub(crate) fn append_checkpoint(
        &mut self,
        interval: Option<&ReadingInterval>,
        event: &AuditEvent,
    ) -> Result<()> {
        let canonical: Option<ReadingInterval> = interval.map(canonicalized).transpose()?;
        let insertion = match &canonical {
            Some(interval) => Some(self.validate_effective_insertion(interval)?),
            None => None,
        };
        self.transaction(|store| {
            if let Some(interval) = &canonical {
                store.insert_row(interval)?;
            }
            store.insert_unique(event)
        })?;
        if let (Some(interval), Some(insertion)) = (canonical, insertion) {
            self.record_inserted_interval(interval, insertion);
        }
        Ok(())
    }

    // MARK: - Internals

    fn migrate(&mut self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(ReadingStoreError::InvalidData(
                "database schema is newer than this application".into(),
            ));
        }
        if version == 0 {
            self.transaction(|store| {
                for sql in SCHEMA {
                    run(&store.conn, sql, [])?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// `BEGIN IMMEDIATE` … `COMMIT`; on any failure (including the commit) rolls back and forgets the
    /// page-source index, which the body may have extended.
    fn transaction<T>(&mut self, body: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        run(&self.conn, "BEGIN IMMEDIATE", [])?;
        let result = body(self).and_then(|value| {
            run(&self.conn, "COMMIT", [])?;
            Ok(value)
        });
        if result.is_err() {
            let _ = run(&self.conn, "ROLLBACK", []);
            self.page_source_ends = None;
        }
        result
    }

    fn validate_effective_insertion(&mut self, interval: &ReadingInterval) -> Result<usize> {
        if self.decoded_row::<BookRecord>(&interval.book_id)?.is_none() {
            return Err(ReadingStoreError::InvalidData(
                "interval refers to an unknown book".into(),
            ));
        }
        validate_interval(interval)?;
        self.ensure_effective_cache()?;
        if self
            .interval_id_cache
            .as_ref()
            .is_some_and(|ids| ids.contains(&interval.id))
        {
            return Err(ReadingStoreError::Conflict(format!(
                "interval id {} already exists",
                interval.id
            )));
        }
        let intervals = self.effective_cache.as_deref().unwrap_or_default();
        let low = intervals.partition_point(|existing| interval_order(existing, interval).is_lt());
        // Page markers credit no time, so they neither conflict with nor shield real intervals.
        if is_page_marker(interval) {
            return Ok(low);
        }
        if let Some(before) = intervals[..low].iter().rev().find(|i| !is_page_marker(i)) {
            if before.end > interval.start {
                return Err(ReadingStoreError::InvalidData(format!(
                    "intervals {} and {} overlap",
                    before.id, interval.id
                )));
            }
        }
        if let Some(after) = intervals[low..].iter().find(|i| !is_page_marker(i)) {
            if interval.end > after.start {
                return Err(ReadingStoreError::InvalidData(format!(
                    "intervals {} and {} overlap",
                    interval.id, after.id
                )));
            }
        }
        Ok(low)
    }

    fn upsert_book(&self, book: &BookRecord) -> Result<()> {
        run(
            &self.conn,
            "INSERT INTO books (id, payload) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
            params![book.id, encode_base64(book)?],
        )?;
        Ok(())
    }

    fn insert_row<T: Row>(&self, row: &T) -> Result<()> {
        row.insert(&self.conn, &encode_base64(row)?)?;
        Ok(())
    }

    /// Inserts a row whose id is new; an identical row already stored is accepted, a different one conflicts.
    fn insert_unique<T: Row>(&self, value: &T) -> Result<()> {
        if let Some(existing) = self.decoded_row::<T>(value.row_id())? {
            if !canonically_equal(&existing, value)? {
                return Err(ReadingStoreError::Conflict(format!(
                    "{} id {} already exists",
                    T::TABLE,
                    value.row_id()
                )));
            }
            return Ok(());
        }
        self.insert_row(value)
    }

    fn decoded_row<T: Row>(&self, id: &str) -> Result<Option<T>> {
        let mut statement = self
            .conn
            .prepare_cached(&format!("SELECT payload FROM {} WHERE id = ?", T::TABLE))?;
        let mut rows = statement.query([id])?;
        match rows.next()? {
            Some(row) => Ok(Some(decode_payload(
                payload_bytes(row.get_ref(0)?, T::TABLE)?,
                T::TABLE,
            )?)),
            None => Ok(None),
        }
    }

    fn insert_archive(&mut self, snapshot: &HistoryArchive, allow_identical: bool) -> Result<()> {
        for book in &snapshot.books {
            let existing = if allow_identical {
                self.decoded_row::<BookRecord>(&book.id)?
            } else {
                None
            };
            let Some(existing) = existing else {
                self.upsert_book(book)?;
                continue;
            };
            if substantive_book(&existing) == substantive_book(book) {
                continue;
            }
            if book.observed_at <= existing.observed_at {
                if book.observed_at == existing.observed_at {
                    return Err(ReadingStoreError::Conflict(format!(
                        "book id {} has conflicting metadata at the same observation time",
                        book.id
                    )));
                }
                continue;
            }
            self.upsert_book(book)?;
            self.record_book_observation(Some(&existing), book)?;
        }
        for interval in &snapshot.intervals {
            let existing = if allow_identical {
                self.decoded_row::<ReadingInterval>(&interval.id)?
            } else {
                None
            };
            match existing {
                Some(existing) => {
                    if !canonically_equal(&existing, interval)? {
                        return Err(ReadingStoreError::Conflict(format!(
                            "interval id {} already exists",
                            interval.id
                        )));
                    }
                }
                None => self.insert_row(interval)?,
            }
        }
        for correction in &snapshot.corrections {
            self.insert_unique(correction)?;
        }
        for goal in &snapshot.goals {
            self.insert_unique(goal)?;
        }
        for event in &snapshot.events {
            self.insert_unique(event)?;
        }
        for progress in &snapshot.progress {
            self.insert_unique(progress)?;
        }
        for merge in &snapshot.merges {
            self.insert_unique(merge)?;
        }
        Ok(())
    }

    fn clear_all(&mut self) -> Result<()> {
        for table in [
            "corrections",
            "events",
            "progress",
            "merges",
            "intervals",
            "goals",
            "books",
        ] {
            run(&self.conn, &format!("DELETE FROM {table}"), [])?;
        }
        Ok(())
    }

    /// Refuses an output or input path that is the live database, its WAL or its shared memory, by
    /// name, through a link, or as another hard link to the same file.
    fn reject_owned_database_path(&self, candidate: &Path) -> Result<()> {
        let mut owned = vec![self.path.clone()];
        for suffix in ["-wal", "-shm"] {
            let mut name = self.path.clone().into_os_string();
            name.push(suffix);
            owned.push(PathBuf::from(name));
        }
        let candidate_path = files::resolved_path(candidate);
        let candidate_identity = files::file_identity(candidate);
        for item in &owned {
            if candidate_path == files::resolved_path(item) {
                return Err(ReadingStoreError::InvalidData(
                    "output path is owned by the live database".into(),
                ));
            }
            if let (Some(candidate), Some(owned)) = (candidate_identity, files::file_identity(item))
            {
                if candidate == owned {
                    return Err(ReadingStoreError::InvalidData(
                        "output path resolves to the live database".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interval(id: &str, session: &str, from: f64, to: f64) -> ReadingInterval {
        ReadingInterval {
            id: id.into(),
            session_id: session.into(),
            book_id: "book".into(),
            start: SwiftDate::from_unix(1_700_000_000.0 + from),
            end: SwiftDate::from_unix(1_700_000_000.0 + to),
            duration: to - from,
            timezone_id: "UTC".into(),
            mode: ReadingMode::Automatic,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        }
    }

    #[test]
    fn failed_checkpoint_writes_neither_interval_nor_event() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = ReadingStore::open(directory.path().join("history.sqlite")).unwrap();
        store
            .save_book(&BookRecord::new(
                "book",
                "Synthetic",
                "manual",
                SwiftDate::from_unix(1_700_000_000.0),
            ))
            .unwrap();
        store
            .append_interval(&interval("one", "s1", 0.0, 10.0))
            .unwrap();
        let mut marker = AuditEvent::new(
            SwiftDate::from_unix(1_700_000_000.0),
            "trackingCheckpoint",
            "existing",
        );
        marker.id = "must-rollback".into();
        store.append_event(&marker).unwrap();
        let persisted = store
            .archive()
            .unwrap()
            .events
            .into_iter()
            .find(|e| e.id == marker.id)
            .unwrap();
        let mut conflicting = persisted.clone();
        conflicting.detail = "conflict".into();

        let error = store
            .append_checkpoint(
                Some(&interval("rolled-back", "s3", 10.0, 11.0)),
                &conflicting,
            )
            .unwrap_err();
        assert!(matches!(error, ReadingStoreError::Conflict(_)), "{error}");
        let archive = store.archive().unwrap();
        assert!(!archive.intervals.iter().any(|i| i.id == "rolled-back"));
        assert_eq!(
            archive.events.iter().find(|e| e.id == marker.id),
            Some(&persisted)
        );
        assert_eq!(
            store.effective_intervals().unwrap().len(),
            1,
            "the cache never saw the rolled-back fragment"
        );

        let mut next = AuditEvent::new(
            SwiftDate::from_unix(1_700_000_011.0),
            "trackingCheckpoint",
            "next",
        );
        next.id = "next".into();
        store
            .append_checkpoint(Some(&interval("two", "s3", 10.0, 11.0)), &next)
            .unwrap();
        store.append_checkpoint(None, &next).unwrap();
        assert_eq!(
            store
                .effective_intervals()
                .unwrap()
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
    }
}
