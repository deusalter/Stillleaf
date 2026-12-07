//! Shared builders for the store tests, mirroring the Swift tests' defaults.
#![allow(dead_code)]

use std::path::Path;

use stillleaf_core::*;
use tempfile::TempDir;

pub const T0: f64 = 1_700_000_000.0;

/// `start.addingTimeInterval(offset)` with `start = Date(timeIntervalSince1970: 1_700_000_000)`.
pub fn at(offset: f64) -> SwiftDate {
    SwiftDate::from_unix(T0).adding(offset)
}

/// `BookRecord(id:title:)`: source "manual".
pub fn book(id: &str, title: &str) -> BookRecord {
    BookRecord::new(id, title, "manual", at(0.0))
}

pub fn interval(
    id: &str,
    session: &str,
    book: &str,
    from: f64,
    to: f64,
    mode: ReadingMode,
) -> ReadingInterval {
    ReadingInterval {
        id: id.into(),
        session_id: session.into(),
        book_id: book.into(),
        start: at(from),
        end: at(to),
        duration: to - from,
        timezone_id: "UTC".into(),
        mode,
        disposition: IntervalDisposition::Credited,
        audio_session_id: None,
    }
}

pub fn event(id: &str, date: SwiftDate, kind: &str, detail: &str) -> AuditEvent {
    let mut event = AuditEvent::new(date, kind, detail);
    event.id = id.into();
    event
}

pub fn correction(
    id: &str,
    originals: &[&str],
    replacements: Vec<ReadingInterval>,
    reason: &str,
) -> IntervalCorrection {
    IntervalCorrection {
        id: id.into(),
        created_at: at(1_000.0),
        original_ids: originals.iter().map(|s| s.to_string()).collect(),
        replacements,
        reason: reason.into(),
    }
}

pub fn archive() -> HistoryArchive {
    HistoryArchive::new(SwiftDate::now())
}

pub fn temp() -> TempDir {
    tempfile::tempdir().unwrap()
}

pub fn open(directory: &TempDir, name: &str) -> ReadingStore {
    ReadingStore::open(directory.path().join(name)).unwrap()
}

/// A fresh store in its own directory; keep the directory alive as long as the store.
pub fn make_store() -> (TempDir, ReadingStore) {
    let directory = temp();
    let store = open(&directory, "history.sqlite");
    (directory, store)
}

pub fn write_archive(path: &Path, archive: &HistoryArchive) {
    std::fs::write(path, codec::encode(archive).unwrap()).unwrap();
}

/// Everything but `exportedAt`, as the Swift tests' `sameHistory`.
pub fn same_history(lhs: &HistoryArchive, rhs: &HistoryArchive) -> bool {
    lhs.version == rhs.version
        && lhs.books == rhs.books
        && lhs.intervals == rhs.intervals
        && lhs.corrections == rhs.corrections
        && lhs.goals == rhs.goals
        && lhs.events == rhs.events
        && lhs.progress == rhs.progress
        && lhs.merges == rhs.merges
}

pub fn ids(intervals: &[ReadingInterval]) -> Vec<&str> {
    intervals.iter().map(|i| i.id.as_str()).collect()
}

pub fn is_invalid(result: Result<(), ReadingStoreError>) -> bool {
    matches!(result, Err(ReadingStoreError::InvalidData(_)))
}

pub fn is_conflict(result: Result<(), ReadingStoreError>) -> bool {
    matches!(result, Err(ReadingStoreError::Conflict(_)))
}

pub fn progress(id: &str, book: &str, observed_at: SwiftDate, source: &str) -> ProgressObservation {
    ProgressObservation {
        id: id.into(),
        book_id: book.into(),
        observed_at,
        page: None,
        total_pages: None,
        fraction: None,
        location: None,
        source: source.into(),
        reliable: true,
        audio: None,
        session_id: None,
    }
}

pub fn adjustment(
    pages: i64,
    recorded_at: SwiftDate,
    reason: &str,
) -> ManualPageAdjustmentEvidence {
    ManualPageAdjustmentEvidence {
        pages,
        recorded_at,
        reason: reason.into(),
        from_page: None,
        to_page: None,
    }
}

pub fn page_turn(from: i64, to: i64) -> PageTurnEvidence {
    PageTurnEvidence {
        content: None,
        total_pages: None,
        from_page: from,
        to_page: to,
        pages_read: to - from,
        visible_pages: 1,
        layout_signature: "layout".into(),
    }
}
