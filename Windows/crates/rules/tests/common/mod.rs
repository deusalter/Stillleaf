//! Builders mirroring the Swift tests' defaults (`ReadingInterval(...)`, `AuditEvent(...)`).
#![allow(dead_code)]

use stillleaf_core::*;
use stillleaf_rules::ZoneCalendar;
use tempfile::TempDir;

/// `Date(timeIntervalSince1970:)`.
pub fn unix(seconds: f64) -> SwiftDate {
    SwiftDate::from_unix(seconds)
}

/// `ISO8601DateFormatter().date(from:)` for `yyyy-MM-ddTHH:mm:ssZ`.
pub fn iso(text: &str) -> SwiftDate {
    let timestamp: jiff::Timestamp = text.parse().expect("ISO-8601 date");
    unix(timestamp.as_second() as f64)
}

/// `calendar.date(from: DateComponents(...))` in `zone`.
pub fn local(zone: &str, year: i64, month: i64, day: i64, hour: i64, minute: i64) -> SwiftDate {
    ZoneCalendar::identified(zone)
        .expect("known zone")
        .date_from(year, month, day, hour, minute, 0)
}

/// `BookRecord(id:title:)`: source "manual", observed now.
pub fn book(id: &str, title: &str) -> BookRecord {
    BookRecord::new(id, title, "manual", SwiftDate::now())
}

pub fn authored(id: &str, title: &str, author: Option<&str>) -> BookRecord {
    let mut record = book(id, title);
    record.author = author.map(str::to_owned);
    record
}

/// `ReadingInterval(id:sessionID:bookID:start:end:duration:timezoneID:mode:)`, credited.
#[allow(clippy::too_many_arguments)]
pub fn interval(
    id: &str,
    session: &str,
    book: &str,
    start: SwiftDate,
    end: SwiftDate,
    duration: f64,
    zone: &str,
    mode: ReadingMode,
) -> ReadingInterval {
    ReadingInterval {
        id: id.into(),
        session_id: session.into(),
        book_id: book.into(),
        start,
        end,
        duration,
        timezone_id: zone.into(),
        mode,
        disposition: IntervalDisposition::Credited,
        audio_session_id: None,
    }
}

/// An automatic UTC interval whose duration is its wall span.
pub fn auto(
    id: &str,
    session: &str,
    book: &str,
    start: SwiftDate,
    seconds: f64,
) -> ReadingInterval {
    interval(
        id,
        session,
        book,
        start,
        start.adding(seconds),
        seconds,
        "UTC",
        ReadingMode::Automatic,
    )
}

pub fn excluded(mut interval: ReadingInterval) -> ReadingInterval {
    interval.disposition = IntervalDisposition::Excluded;
    interval
}

pub fn event(
    id: &str,
    date: SwiftDate,
    kind: &str,
    book: Option<&str>,
    session: Option<&str>,
    detail: &str,
) -> AuditEvent {
    let mut event = AuditEvent::new(date, kind, detail);
    event.id = id.into();
    event.book_id = book.map(str::to_owned);
    event.session_id = session.map(str::to_owned);
    event
}

pub fn evidence(from: i64, to: i64, visible: i64, layout: &str) -> PageTurnEvidence {
    PageTurnEvidence {
        content: None,
        total_pages: None,
        from_page: from,
        to_page: to,
        pages_read: to - from,
        visible_pages: visible,
        layout_signature: layout.into(),
    }
}

pub fn page_turn(
    id: &str,
    date: SwiftDate,
    book: &str,
    session: &str,
    evidence: PageTurnEvidence,
) -> AuditEvent {
    let mut result = event(
        id,
        date,
        "pageTurn",
        Some(book),
        Some(session),
        "Observed adjacent reader pages.",
    );
    result.page_turn = Some(evidence);
    result
}

pub fn adjustment(
    id: &str,
    date: SwiftDate,
    book: &str,
    session: &str,
    pages: i64,
    recorded_at: SwiftDate,
) -> AuditEvent {
    let mut result = event(
        id,
        date,
        "manualPageAdjustment",
        Some(book),
        Some(session),
        "User correction.",
    );
    result.page_adjustment = Some(ManualPageAdjustmentEvidence {
        pages,
        recorded_at,
        reason: "User correction".into(),
        from_page: None,
        to_page: None,
    });
    result
}

pub fn completion(
    id: &str,
    book: &str,
    observed_at: SwiftDate,
    finished_at: Option<SwiftDate>,
    imported: bool,
) -> AuditEvent {
    let mut result = event(
        id,
        observed_at,
        "bookCompleted",
        Some(book),
        None,
        "Completion",
    );
    result.completion = Some(BookCompletionEvidence {
        started_at: None,
        finished_at,
        source: if imported { "Catalog" } else { "User edit" }.into(),
        imported,
    });
    result
}

/// `BookMerge(sourceID:targetID:)`: active.
pub fn merge(source: &str, target: &str) -> BookMerge {
    BookMerge {
        id: new_id(),
        source_id: source.into(),
        target_id: target.into(),
        active: true,
        date: SwiftDate::now(),
    }
}

/// `GoalChange(effectiveDay:minutes:pages:primaryUnit:)`.
pub fn goal(
    day: &str,
    minutes: f64,
    pages: Option<f64>,
    unit: Option<DailyGoalUnit>,
) -> GoalChange {
    GoalChange {
        id: new_id(),
        effective_day: day.into(),
        minutes,
        pages,
        created_at: SwiftDate::now(),
        primary_unit: unit,
    }
}

pub fn progress(book: &str, observed_at: SwiftDate, source: &str) -> ProgressObservation {
    ProgressObservation {
        id: new_id(),
        book_id: book.into(),
        observed_at,
        page: None,
        total_pages: None,
        fraction: None,
        location: None,
        source: source.into(),
        reliable: false,
        audio: None,
        session_id: None,
    }
}

pub fn make_store() -> (TempDir, ReadingStore) {
    let directory = tempfile::tempdir().expect("temporary directory");
    let store = ReadingStore::open(directory.path().join("history.sqlite")).expect("store");
    (directory, store)
}

pub fn sum_durations(intervals: &[ReadingInterval]) -> f64 {
    intervals.iter().fold(0.0, |total, i| total + i.duration)
}

pub fn assert_close(actual: f64, expected: f64, accuracy: f64) {
    assert!(
        (actual - expected).abs() <= accuracy,
        "expected {expected} ± {accuracy}, got {actual}"
    );
}
