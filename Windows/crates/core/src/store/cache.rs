//! Table rows and the decoded-row cache (`DecodedRowCache.swift`).
//!
//! A full read still scans every stored payload, but decodes a row again only when its bytes
//! changed, so the reads that follow each save cost a scan of the history rather than a JSON decode
//! of all of it. Entries are keyed by table and rowid and checked against the stored bytes, so a
//! rolled-back write or a row rewritten by another connection can never be served stale.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, types::ValueRef, Connection};
use serde::{de::DeserializeOwned, Serialize};

use crate::codec;
use crate::date::SwiftDate;
use crate::models::*;

use super::{run, ReadingStoreError};

type Result<T> = std::result::Result<T, ReadingStoreError>;
pub(crate) type Slot<T> = HashMap<i64, (Vec<u8>, T)>;

#[derive(Default)]
pub(crate) struct DecodedRowCache {
    books: Slot<BookRecord>,
    intervals: Slot<ReadingInterval>,
    corrections: Slot<IntervalCorrection>,
    goals: Slot<GoalChange>,
    events: Slot<AuditEvent>,
    progress: Slot<ProgressObservation>,
    merges: Slot<BookMerge>,
}

/// A journal row: its table, its id, and how it is inserted (with the indexed columns Swift fills).
pub(crate) trait Row: Serialize + DeserializeOwned + Clone {
    const TABLE: &'static str;
    fn row_id(&self) -> &str;
    fn slot(cache: &mut DecodedRowCache) -> &mut Slot<Self>;
    fn insert(&self, conn: &Connection, payload: &str) -> rusqlite::Result<()> {
        run(
            conn,
            &format!("INSERT INTO {} (id, payload) VALUES (?, ?)", Self::TABLE),
            params![self.row_id(), payload],
        )
    }
}

macro_rules! plain_row {
    ($type:ty, $table:literal, $field:ident) => {
        impl Row for $type {
            const TABLE: &'static str = $table;
            fn row_id(&self) -> &str {
                &self.id
            }
            fn slot(cache: &mut DecodedRowCache) -> &mut Slot<Self> {
                &mut cache.$field
            }
        }
    };
}

plain_row!(BookRecord, "books", books);
plain_row!(IntervalCorrection, "corrections", corrections);
plain_row!(GoalChange, "goals", goals);

impl Row for ReadingInterval {
    const TABLE: &'static str = "intervals";
    fn row_id(&self) -> &str {
        &self.id
    }
    fn slot(cache: &mut DecodedRowCache) -> &mut Slot<Self> {
        &mut cache.intervals
    }
    fn insert(&self, conn: &Connection, payload: &str) -> rusqlite::Result<()> {
        run(
            conn,
            "INSERT INTO intervals (id, session_id, book_id, start, end, payload) VALUES (?, ?, ?, ?, ?, ?)",
            params![self.id, self.session_id, self.book_id, self.start.unix(), self.end.unix(), payload],
        )
    }
}

impl Row for AuditEvent {
    const TABLE: &'static str = "events";
    fn row_id(&self) -> &str {
        &self.id
    }
    fn slot(cache: &mut DecodedRowCache) -> &mut Slot<Self> {
        &mut cache.events
    }
    fn insert(&self, conn: &Connection, payload: &str) -> rusqlite::Result<()> {
        run(
            conn,
            "INSERT INTO events (id, book_id, session_id, date, payload) VALUES (?, ?, ?, ?, ?)",
            params![
                self.id,
                self.book_id.as_deref().unwrap_or(""),
                self.session_id.as_deref().unwrap_or(""),
                self.date.unix(),
                payload
            ],
        )
    }
}

impl Row for ProgressObservation {
    const TABLE: &'static str = "progress";
    fn row_id(&self) -> &str {
        &self.id
    }
    fn slot(cache: &mut DecodedRowCache) -> &mut Slot<Self> {
        &mut cache.progress
    }
    fn insert(&self, conn: &Connection, payload: &str) -> rusqlite::Result<()> {
        run(
            conn,
            "INSERT INTO progress (id, book_id, date, payload) VALUES (?, ?, ?, ?)",
            params![self.id, self.book_id, self.observed_at.unix(), payload],
        )
    }
}

impl Row for BookMerge {
    const TABLE: &'static str = "merges";
    fn row_id(&self) -> &str {
        &self.id
    }
    fn slot(cache: &mut DecodedRowCache) -> &mut Slot<Self> {
        &mut cache.merges
    }
    fn insert(&self, conn: &Connection, payload: &str) -> rusqlite::Result<()> {
        run(
            conn,
            "INSERT INTO merges (id, source_id, target_id, date, payload) VALUES (?, ?, ?, ?, ?)",
            params![
                self.id,
                self.source_id,
                self.target_id,
                self.date.unix(),
                payload
            ],
        )
    }
}

/// Payload column bytes: base64 text of the JSON. Anything else is an invalid payload.
pub(crate) fn payload_bytes<'a>(value: ValueRef<'a>, table: &str) -> Result<&'a [u8]> {
    match value {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Ok(bytes),
        _ => Err(ReadingStoreError::InvalidData(format!(
            "invalid payload in {table}"
        ))),
    }
}

pub(crate) fn decode_payload<T: DeserializeOwned>(bytes: &[u8], table: &str) -> Result<T> {
    let data = STANDARD
        .decode(bytes)
        .map_err(|_| ReadingStoreError::InvalidData(format!("invalid payload in {table}")))?;
    Ok(codec::decode(&data)?)
}

/// Every row of a table `ORDER BY rowid`, through the cache when one is given.
pub(crate) fn read_rows<T: Row>(
    conn: &Connection,
    cache: Option<&mut DecodedRowCache>,
) -> Result<Vec<T>> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT rowid, payload FROM {} ORDER BY rowid",
        T::TABLE
    ))?;
    let mut rows = statement.query([])?;
    let mut cache = cache;
    let mut previous = cache.as_deref_mut().map(|c| std::mem::take(T::slot(c)));
    let mut current: Slot<T> = HashMap::new();
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let rowid: i64 = row.get(0)?;
        let bytes = payload_bytes(row.get_ref(1)?, T::TABLE)?;
        if let Some(previous) = previous.as_mut() {
            if let Some((stored, value)) = previous.remove(&rowid) {
                if !bytes.is_empty() && stored == bytes {
                    result.push(value.clone());
                    current.insert(rowid, (stored, value));
                    continue;
                }
            }
            let value: T = decode_payload(bytes, T::TABLE)?;
            current.insert(rowid, (bytes.to_vec(), value.clone()));
            result.push(value);
        } else {
            result.push(decode_payload(bytes, T::TABLE)?);
        }
    }
    if let Some(cache) = cache {
        *T::slot(cache) = current;
    }
    Ok(result)
}

/// All seven tables. `exportedAt` is now, as `HistoryArchive()` sets it.
pub(crate) fn read_archive(
    conn: &Connection,
    cache: Option<&mut DecodedRowCache>,
) -> Result<HistoryArchive> {
    let mut cache = cache;
    let mut archive = HistoryArchive::new(SwiftDate::now());
    archive.books = read_rows(conn, cache.as_deref_mut())?;
    archive.intervals = read_rows(conn, cache.as_deref_mut())?;
    archive.corrections = read_rows(conn, cache.as_deref_mut())?;
    archive.goals = read_rows(conn, cache.as_deref_mut())?;
    archive.events = read_rows(conn, cache.as_deref_mut())?;
    archive.progress = read_rows(conn, cache.as_deref_mut())?;
    archive.merges = read_rows(conn, cache)?;
    Ok(archive)
}

/// One cache per database file for read-only snapshots (`DecodedRowCache.shared(for:)`).
pub(crate) fn with_shared_cache<R>(path: &Path, body: impl FnOnce(&mut DecodedRowCache) -> R) -> R {
    static SHARED: OnceLock<Mutex<HashMap<PathBuf, DecodedRowCache>>> = OnceLock::new();
    let key = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut caches = SHARED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    body(caches.entry(key).or_default())
}
