//! Sync deletions that outlive their rows (`SyncTombstones.swift`).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::date::SwiftDate;
use crate::models::{BookRecord, HistoryArchive, ReadingInterval};

/// Deletions that have to outlive the rows they removed. The journal deletes for real (a privacy
/// deletion leaves nothing behind), so without a note of what was deleted, the next sync would bring
/// it back from another device. Encoded like the Mac's `tombstones.json`: both maps required, dates
/// in milliseconds since 1970.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncTombstones {
    /// Deleted reading sessions by session id, with when they were deleted.
    pub sessions: BTreeMap<String, SwiftDate>,
    /// Deleted books by journal book id. A book observed again after its deletion (imported afresh)
    /// is a new book as far as its tombstone is concerned.
    pub books: BTreeMap<String, SwiftDate>,
}

fn later(existing: Option<&SwiftDate>, date: SwiftDate) -> SwiftDate {
    // Swift's `max(x, y)` returns `y` unless `y < x`.
    match existing {
        Some(&old) if date < old => old,
        _ => date,
    }
}

impl SyncTombstones {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.books.is_empty()
    }

    pub fn delete_session(&mut self, id: &str, at: SwiftDate) {
        if id.is_empty() {
            return;
        }
        let date = later(self.sessions.get(id), at);
        self.sessions.insert(id.to_owned(), date);
    }

    pub fn delete_book(&mut self, id: &str, at: SwiftDate) {
        if id.is_empty() {
            return;
        }
        let date = later(self.books.get(id), at);
        self.books.insert(id.to_owned(), date);
    }

    /// Takes every deletion another device knows of. Returns whether anything was new.
    pub fn merge(&mut self, other: &SyncTombstones) -> bool {
        let before = self.clone();
        for (id, date) in &other.sessions {
            self.delete_session(id, *date);
        }
        for (id, date) in &other.books {
            self.delete_book(id, *date);
        }
        *self != before
    }

    /// Forgets deletions older than `cutoff`. By then every device that syncs has long applied them.
    pub fn prune(&mut self, cutoff: SwiftDate) {
        self.sessions.retain(|_, date| *date >= cutoff);
        self.books.retain(|_, date| *date >= cutoff);
    }

    /// True when the tombstone for this book still applies to this record of it.
    pub fn covers(&self, book: &BookRecord) -> bool {
        self.books
            .get(&book.id)
            .is_some_and(|date| book.observed_at <= *date)
    }

    /// An archive without anything these deletions cover, still consistent with itself: a deleted
    /// interval takes with it the corrections built on it and the page events it anchored.
    pub fn filtering(&self, archive: &HistoryArchive) -> HistoryArchive {
        if self.is_empty() {
            return archive.clone();
        }
        let mut result = archive.clone();
        let gone_books: HashSet<String> = archive
            .books
            .iter()
            .filter(|b| self.covers(b))
            .map(|b| b.id.clone())
            .collect();
        result.books.retain(|b| !gone_books.contains(&b.id));
        let gone = |interval: &ReadingInterval| {
            gone_books.contains(&interval.book_id)
                || self.sessions.contains_key(&interval.session_id)
        };
        let mut removed: HashSet<String> = archive
            .intervals
            .iter()
            .filter(|i| gone(i))
            .map(|i| i.id.clone())
            .collect();
        // A correction is dropped with any interval it touches; its other replacements go with it,
        // and so on down the chain.
        let mut corrections = archive.corrections.clone();
        let mut changed = true;
        while changed {
            changed = false;
            corrections.retain(|correction| {
                let touches = correction
                    .original_ids
                    .iter()
                    .any(|id| removed.contains(id))
                    || correction
                        .replacements
                        .iter()
                        .any(|r| removed.contains(&r.id) || gone(r));
                if !touches {
                    return true;
                }
                for id in correction
                    .original_ids
                    .iter()
                    .chain(correction.replacements.iter().map(|r| &r.id))
                {
                    if removed.insert(id.clone()) {
                        changed = true;
                    }
                }
                false
            });
        }
        result.corrections = corrections;
        result.intervals.retain(|i| !removed.contains(&i.id));
        result.events.retain(|event| {
            !(event
                .book_id
                .as_ref()
                .is_some_and(|b| gone_books.contains(b))
                || event
                    .session_id
                    .as_ref()
                    .is_some_and(|s| self.sessions.contains_key(s)))
        });
        result.progress.retain(|p| !gone_books.contains(&p.book_id));
        result
            .merges
            .retain(|m| !gone_books.contains(&m.source_id) && !gone_books.contains(&m.target_id));
        result
    }
}

/// What one merge of another device's journal did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncMergeReport {
    /// Reading intervals that were new to this device.
    pub added_intervals: usize,
    pub added_books: usize,
    pub added_events: usize,
    /// Sessions left out because they overlap reading already recorded here: one person cannot have
    /// read two things at once, and the journal refuses overlapping time.
    pub skipped_sessions: Vec<String>,
    /// Edits to a session that this device has already edited differently.
    pub skipped_corrections: usize,
}

impl SyncMergeReport {
    pub fn changed_anything(&self) -> bool {
        self.added_intervals + self.added_books + self.added_events > 0
    }

    pub fn add(&mut self, other: &SyncMergeReport) {
        self.added_intervals += other.added_intervals;
        self.added_books += other.added_books;
        self.added_events += other.added_events;
        self.skipped_sessions
            .extend(other.skipped_sessions.iter().cloned());
        self.skipped_corrections += other.skipped_corrections;
    }
}
