//! Completed books, ratings and reviews from audit evidence (`BookHistory.swift`).

use std::cmp::Ordering;
use std::collections::HashMap;

use serde::Serialize;
use stillleaf_core::{AuditEvent, BookCompletionEvidence, BookRecord, SwiftDate};

use crate::calendar::cmp_dates;
use crate::text::localized_standard_compare;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedBookEntry {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub started_at: Option<SwiftDate>,
    pub finished_at: Option<SwiftDate>,
    pub source: String,
    pub imported: bool,
}

pub struct BookHistory;

impl BookHistory {
    /// Manual completion evidence is an explicit user override and stays authoritative over later
    /// catalog imports. Within either class the latest event wins; array order resolves equal dates.
    pub fn completed_books(books: &[BookRecord], events: &[AuditEvent]) -> Vec<FinishedBookEntry> {
        let mut books_by_id: HashMap<&str, &BookRecord> = HashMap::new();
        for book in books {
            books_by_id.insert(&book.id, book);
        }
        let mut candidates: HashMap<&str, Vec<(usize, &AuditEvent, &BookCompletionEvidence)>> =
            HashMap::new();
        for (index, event) in events.iter().enumerate() {
            let (Some(book_id), Some(evidence)) = (&event.book_id, &event.completion) else {
                continue;
            };
            if event.kind != "bookCompleted" || !books_by_id.contains_key(book_id.as_str()) {
                continue;
            }
            candidates
                .entry(book_id)
                .or_default()
                .push((index, event, evidence));
        }
        let mut output: Vec<FinishedBookEntry> = vec![];
        for (book_id, values) in candidates {
            let manual: Vec<_> = values.iter().copied().filter(|v| !v.2.imported).collect();
            let pool = if manual.is_empty() { &values } else { &manual };
            let chosen = pool
                .iter()
                .copied()
                .max_by(|lhs, rhs| latest_order(lhs.1.date, lhs.0, rhs.1.date, rhs.0));
            let (Some((_, _, evidence)), Some(book)) = (chosen, books_by_id.get(book_id)) else {
                continue;
            };
            output.push(FinishedBookEntry {
                id: book_id.to_owned(),
                title: book.title.clone(),
                author: book.author.clone(),
                started_at: evidence.started_at,
                finished_at: evidence.finished_at,
                source: evidence.source.clone(),
                imported: evidence.imported,
            });
        }
        output.sort_by(finished_order);
        output
    }

    /// The latest explicit rating; a latest clear returns `None` rather than an older rating.
    pub fn rating(book_id: &str, events: &[AuditEvent]) -> Option<f64> {
        events
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.kind == "bookRated" && e.book_id.as_deref() == Some(book_id) && e.rating.is_some()
            })
            .max_by(|lhs, rhs| latest_order(lhs.1.date, lhs.0, rhs.1.date, rhs.0))
            .and_then(|(_, e)| e.rating.as_ref().and_then(|r| r.value))
    }

    /// All ratings in one pass. Later input wins equal-date ties, including clears.
    pub fn ratings(events: &[AuditEvent]) -> HashMap<String, f64> {
        let mut latest: HashMap<&str, &AuditEvent> = HashMap::new();
        for event in events {
            if event.kind != "bookRated" || event.rating.is_none() {
                continue;
            }
            let Some(id) = event.book_id.as_deref() else {
                continue;
            };
            if latest
                .get(id)
                .is_none_or(|existing| existing.date <= event.date)
            {
                latest.insert(id, event);
            }
        }
        latest
            .into_iter()
            .filter_map(|(id, e)| Some((id.to_owned(), e.rating.as_ref()?.value?)))
            .collect()
    }

    /// The latest explicit review text; a latest clear returns `None`.
    pub fn review(book_id: &str, events: &[AuditEvent]) -> Option<String> {
        events
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.kind == "bookReviewed"
                    && e.book_id.as_deref() == Some(book_id)
                    && e.review.is_some()
            })
            .max_by(|lhs, rhs| latest_order(lhs.1.date, lhs.0, rhs.1.date, rhs.0))
            .and_then(|(_, e)| e.review.as_ref().and_then(|r| r.text.clone()))
    }
}

/// Orders by date, then by archive position, so `max_by` picks the latest and last.
fn latest_order(
    lhs_date: SwiftDate,
    lhs_index: usize,
    rhs_date: SwiftDate,
    rhs_index: usize,
) -> Ordering {
    if lhs_date == rhs_date {
        lhs_index.cmp(&rhs_index)
    } else {
        cmp_dates(lhs_date, rhs_date)
    }
}

/// Newest finish first, then undated, then by title and id.
fn finished_order(lhs: &FinishedBookEntry, rhs: &FinishedBookEntry) -> Ordering {
    match (lhs.finished_at, rhs.finished_at) {
        (Some(left), Some(right)) if left != right => cmp_dates(right, left),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => localized_standard_compare(&lhs.title, &rhs.title).then_with(|| lhs.id.cmp(&rhs.id)),
    }
}
