//! The store's static rules, ported from the private statics of `ReadingStore.swift` and the few
//! validators it calls in other BooksCore files (`ManualPageAdjustmentEvidence.isValid(for:)`,
//! `PageTurnTracker.valid(_:)`, `ReadingCompletionDates.validationMessage(now:)`).
//!
//! Character counts: Swift's `String.count` counts grapheme clusters. This crate has no grapheme
//! segmentation, so the length limits below count Unicode scalars, which is never fewer. A string
//! that is within a limit only because of combining marks is accepted by the Mac and refused here.

use std::collections::{HashMap, HashSet};

use crate::codec;
use crate::date::SwiftDate;
use crate::models::*;

use super::cache::Row;
use super::ReadingStoreError;

type Result<T> = std::result::Result<T, ReadingStoreError>;

/// `PRAGMA user_version` and the archive `version` this store reads and writes.
pub const SCHEMA_VERSION: i64 = 1;

/// Interval ends and modes by (book id, session id): where page evidence may sit.
pub type PageSources = HashMap<(String, String), Vec<(SwiftDate, ReadingMode)>>;

fn invalid(message: impl Into<String>) -> ReadingStoreError {
    ReadingStoreError::InvalidData(message.into())
}

/// 1900-01-01 through 2200-01-01 UTC.
pub fn valid_date(date: SwiftDate) -> bool {
    let value = date.unix();
    value.is_finite() && (-2_208_988_800.0..=7_258_118_400.0).contains(&value)
}

/// `CharacterSet.controlCharacters`: Unicode general categories Cc and Cf.
pub fn is_control_character(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E
            | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
            | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

fn has_control_characters(value: &str) -> bool {
    value.chars().any(is_control_character)
}

/// `trimmingCharacters(in: .whitespacesAndNewlines)`. Rust's `char::is_whitespace` is the same set
/// (general category Z plus U+0009–U+000D and U+0085).
fn trimmed(value: &str) -> &str {
    value.trim_matches(char::is_whitespace)
}

/// See the module note on grapheme clusters.
fn character_count(value: &str) -> usize {
    value.chars().count()
}

/// `TimeZone(identifier:) != nil`, answered from jiff's bundled tz database.
///
/// Windows must not *write* a zone name that macOS 13's Foundation does not know, or the Mac will
/// refuse the whole journal. That is the tracking side's concern (it chooses the id); this check only
/// decides what the store accepts. Foundation also accepts a few non-IANA spellings such as
/// `GMT+0530`; this does not.
pub fn valid_time_zone(identifier: &str) -> bool {
    !identifier.is_empty() && jiff::tz::TimeZone::get(identifier).is_ok()
}

pub fn valid_page_count(book: &BookRecord) -> bool {
    book.page_count
        .is_none_or(|count| (1..=100_000).contains(&count))
}

pub fn valid_audio_file(book: &BookRecord) -> bool {
    let Some(name) = &book.audio_file_name else {
        return true;
    };
    book.resolved_format() == BookFormat::Audiobook
        && !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

/// `validate(book:)`, the check every single-book save runs.
pub fn validate_book(book: &BookRecord) -> Result<()> {
    if book.id.is_empty()
        || trimmed(&book.title).is_empty()
        || !valid_date(book.observed_at)
        || !valid_audio_file(book)
        || !valid_page_count(book)
    {
        return Err(invalid("book id and title are required"));
    }
    Ok(())
}

/// Everything about a book except when it was observed: two records with the same substance are one.
pub fn substantive_book(book: &BookRecord) -> String {
    [
        book.title.clone(),
        book.author.clone().unwrap_or_default(),
        book.source.clone(),
        book.cover_path.clone().unwrap_or_default(),
        book.cover_source.clone().unwrap_or_default(),
        book.tracking_excluded.to_string(),
        book.sharing_excluded.to_string(),
        book.format
            .map(|f| f.as_str().to_owned())
            .unwrap_or_default(),
        book.audio_file_name.clone().unwrap_or_default(),
        book.page_count.map(|c| c.to_string()).unwrap_or_default(),
    ]
    .join("\u{1f}")
}

/// A manual interval that credits no time: it only anchors pages the user logged without minutes.
pub fn is_page_marker(interval: &ReadingInterval) -> bool {
    interval.mode == ReadingMode::Manual
        && interval.duration == 0.0
        && interval.end.since(interval.start) <= 60.0
}

pub fn validate_interval(interval: &ReadingInterval) -> Result<()> {
    let wall_span = interval.end.since(interval.start);
    let ok = !interval.id.is_empty()
        && !interval.session_id.is_empty()
        && valid_date(interval.start)
        && valid_date(interval.end)
        && wall_span > 0.0
        && interval.duration.is_finite()
        && (interval.duration > 0.0 || is_page_marker(interval))
        && interval.duration <= 366.0 * 86_400.0
        && interval.duration <= wall_span + 2.0
        && valid_time_zone(&interval.timezone_id);
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("invalid interval {}", interval.id)))
    }
}

/// `PageTurnTracker.valid(_ evidence:)`, including the position check it builds from `toPage`.
pub fn valid_page_turn(evidence: &PageTurnEvidence) -> bool {
    const MAXIMUM_OBSERVED_PAGES: i64 = 8;
    let signature = &evidence.layout_signature;
    let position = evidence.to_page > 0
        && evidence.to_page <= 10_000_000
        && (1..=2).contains(&evidence.visible_pages)
        && !signature.is_empty()
        && character_count(signature) <= 128
        && !has_control_characters(signature);
    position
        && evidence
            .content
            .as_ref()
            .is_none_or(ReaderContentCoverage::is_valid)
        && evidence
            .total_pages
            .is_none_or(|total| total >= evidence.to_page && total <= 10_000_000)
        && evidence.from_page > 0
        && evidence.from_page <= 10_000_000
        && evidence.pages_read >= 1
        && evidence.pages_read <= MAXIMUM_OBSERVED_PAGES
        && evidence.to_page.checked_sub(evidence.from_page) == Some(evidence.pages_read)
}

/// `ManualPageAdjustmentEvidence.isValid(for:)`.
pub fn valid_page_adjustment(
    adjustment: &ManualPageAdjustmentEvidence,
    event_date: SwiftDate,
) -> bool {
    let reason = &adjustment.reason;
    let valid_range = match (adjustment.from_page, adjustment.to_page) {
        (None, None) => true,
        (Some(from), Some(to)) => {
            from >= 0 && to <= 1_000_000 && to.checked_sub(from) == Some(adjustment.pages)
        }
        _ => false,
    };
    (1..=1_000_000).contains(&adjustment.pages)
        && valid_date(event_date)
        && valid_date(adjustment.recorded_at)
        && adjustment.recorded_at >= event_date
        && !trimmed(reason).is_empty()
        && character_count(reason) <= 512
        && !has_control_characters(reason)
        && valid_range
}

/// `ReadingCompletionDates(startedAt:finishedAt:).validationMessage(now:) == nil`.
pub fn valid_completion_dates(
    started_at: Option<SwiftDate>,
    finished_at: Option<SwiftDate>,
    now: SwiftDate,
) -> bool {
    let earliest = SwiftDate::from_unix(-2_208_988_800.0);
    let latest = SwiftDate::from_unix(7_258_118_400.0);
    for date in [started_at, finished_at].into_iter().flatten() {
        if !date.unix().is_finite() || date < earliest || date > latest || date > now {
            return false;
        }
    }
    !matches!((started_at, finished_at), (Some(start), Some(finish)) if start > finish)
}

pub fn validate_event(event: &AuditEvent) -> Result<()> {
    let id = &event.id;
    if !valid_date(event.date) {
        return Err(invalid(format!("invalid event date {id}")));
    }
    let typed_payloads = [
        event.page_turn.is_some(),
        event.page_adjustment.is_some(),
        event.completion.is_some(),
        event.rating.is_some(),
        event.annual_goal.is_some(),
        event.review.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if typed_payloads > 1 {
        return Err(invalid(format!("event {id} has multiple typed payloads")));
    }
    let has_book = event.book_id.as_deref().is_some_and(|b| !b.is_empty());
    let has_session = event.session_id.as_deref().is_some_and(|s| !s.is_empty());
    let kind = event.kind.as_str();
    if let Some(evidence) = &event.page_turn {
        if !(kind == "pageTurn" && has_book && has_session && valid_page_turn(evidence)) {
            return Err(invalid(format!("invalid page-turn event {id}")));
        }
    } else if kind == "pageTurn" {
        return Err(invalid(format!(
            "page-turn event {id} has no typed evidence"
        )));
    } else if let Some(adjustment) = &event.page_adjustment {
        if !(kind == "manualPageAdjustment"
            && has_book
            && has_session
            && valid_page_adjustment(adjustment, event.date))
        {
            return Err(invalid(format!(
                "invalid manual page-adjustment event {id}"
            )));
        }
    } else if kind == "manualPageAdjustment" {
        return Err(invalid(format!(
            "manual page-adjustment event {id} has no typed evidence"
        )));
    } else if let Some(completion) = &event.completion {
        let source = trimmed(&completion.source);
        let ok = kind == "bookCompleted"
            && has_book
            && event.session_id.is_none()
            && !source.is_empty()
            && character_count(source) <= 128
            && !has_control_characters(source)
            && completion
                .finished_at
                .is_none_or(|finished| valid_date(finished) && finished <= event.date)
            && valid_completion_dates(completion.started_at, completion.finished_at, event.date);
        if !ok {
            return Err(invalid(format!("invalid book-completion event {id}")));
        }
    } else if kind == "bookCompleted" {
        return Err(invalid(format!(
            "book-completion event {id} has no typed evidence"
        )));
    } else if let Some(rating) = &event.rating {
        if !(kind == "bookRated"
            && has_book
            && event.session_id.is_none()
            && valid_rating(rating.value))
        {
            return Err(invalid(format!("invalid book-rating event {id}")));
        }
    } else if kind == "bookRated" {
        return Err(invalid(format!(
            "book-rating event {id} has no typed evidence"
        )));
    } else if let Some(goal) = &event.annual_goal {
        let ok = kind == "annualGoalChanged"
            && event.book_id.is_none()
            && event.session_id.is_none()
            && (1..=9999).contains(&goal.year)
            && goal.books.is_none_or(|books| (1..=10_000).contains(&books));
        if !ok {
            return Err(invalid(format!("invalid annual-goal event {id}")));
        }
    } else if kind == "annualGoalChanged" {
        return Err(invalid(format!(
            "annual-goal event {id} has no typed evidence"
        )));
    } else if let Some(review) = &event.review {
        let ok = kind == "bookReviewed"
            && has_book
            && event.session_id.is_none()
            && review
                .text
                .as_deref()
                .is_none_or(|text| character_count(text) <= 50_000);
        if !ok {
            return Err(invalid(format!("invalid book-review event {id}")));
        }
    } else if kind == "bookReviewed" {
        return Err(invalid(format!(
            "book-review event {id} has no typed evidence"
        )));
    }
    Ok(())
}

/// Quarter steps from zero to five; `None` is an explicit clear.
pub fn valid_rating(value: Option<f64>) -> bool {
    let Some(value) = value else { return true };
    if !value.is_finite() || !(0.0..=5.0).contains(&value) {
        return false;
    }
    (value * 4.0 - (value * 4.0).round()).abs() < 0.000_000_1
}

pub fn valid_goal(goal: &GoalChange) -> bool {
    let ok = is_day_key(&goal.effective_day)
        && valid_date(goal.created_at)
        && goal.minutes.is_finite()
        && goal.minutes > 0.0
        && goal.minutes <= 1_440.0
        && goal
            .pages
            .is_none_or(|pages| pages.is_finite() && pages > 0.0 && pages <= 1_000_000.0);
    ok && (goal.resolved_unit() != DailyGoalUnit::Pages || goal.pages.is_some())
}

/// A `yyyy-MM-dd` key that en_US_POSIX `DateFormatter` in UTC parses and prints back unchanged. That
/// formatter's calendar is ICU's Gregorian one, which is Julian before 1582-10-15.
pub fn is_day_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    if value.chars().count() != 10 || bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        bytes[range].iter().try_fold(0i64, |sum, b| {
            b.is_ascii_digit().then(|| sum * 10 + i64::from(b - b'0'))
        })
    };
    let (Some(year), Some(month), Some(day)) = (number(0..4), number(5..7), number(8..10)) else {
        return false;
    };
    if year < 1 || !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let leap = if year < 1582 {
        year % 4 == 0
    } else {
        (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
    };
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    // The ten days dropped when the Gregorian calendar began do not exist.
    day <= days && !(year == 1582 && month == 10 && (5..=14).contains(&day))
}

pub fn valid_progress(progress: &ProgressObservation) -> bool {
    if !valid_date(progress.observed_at)
        || !progress
            .fraction
            .is_none_or(|f| f.is_finite() && (0.0..=1.0).contains(&f))
    {
        return false;
    }
    let Some(audio) = &progress.audio else {
        return true;
    };
    let fraction = if audio.is_valid() {
        audio.position_seconds / audio.duration_seconds
    } else {
        0.0
    };
    audio.is_valid()
        && progress.page.is_none()
        && progress.total_pages.is_none()
        && progress
            .fraction
            .is_none_or(|f| (f - fraction).abs() < 0.000_001)
}

/// Observed page turns need a tracked session; a person's own page count may also sit on time they entered.
pub fn mode_hosts(mode: ReadingMode, event: &AuditEvent) -> bool {
    mode == ReadingMode::Automatic
        || (mode == ReadingMode::Manual && event.page_adjustment.is_some())
}

/// Interval ends by book and session, built once per validation.
pub fn page_source_index<'a>(
    intervals: impl IntoIterator<Item = &'a ReadingInterval>,
) -> PageSources {
    let mut index = PageSources::new();
    for interval in intervals {
        index
            .entry((interval.book_id.clone(), interval.session_id.clone()))
            .or_default()
            .push((interval.end, interval.mode));
    }
    index
}

/// A page event belongs at the end (within 1 ms) of an interval of its session whose mode hosts it.
pub fn page_event_has_source_interval(event: &AuditEvent, sources: &PageSources) -> bool {
    if !event.is_page_event() {
        return false;
    }
    let (Some(book_id), Some(session_id)) = (&event.book_id, &event.session_id) else {
        return false;
    };
    sources
        .get(&(book_id.clone(), session_id.clone()))
        .is_some_and(|ends| {
            ends.iter().any(|(end, mode)| {
                mode_hosts(*mode, event) && event.date.since(*end).abs() <= 0.001
            })
        })
}

/// Swift's tuple order on `(start, end, id)`.
pub(crate) fn interval_order(a: &ReadingInterval, b: &ReadingInterval) -> std::cmp::Ordering {
    use std::cmp::Ordering::Equal;
    a.start
        .partial_cmp(&b.start)
        .unwrap_or(Equal)
        .then_with(|| a.end.partial_cmp(&b.end).unwrap_or(Equal))
        .then_with(|| a.id.cmp(&b.id))
}

/// Recorded intervals with every correction applied in order, sorted by (start, end, id).
pub fn effective_intervals(archive: &HistoryArchive) -> Result<Vec<ReadingInterval>> {
    let mut active: HashMap<&str, &ReadingInterval> = archive
        .intervals
        .iter()
        .map(|i| (i.id.as_str(), i))
        .collect();
    let mut seen: HashSet<&str> = active.keys().copied().collect();
    for correction in &archive.corrections {
        let originals: HashSet<&str> = correction.original_ids.iter().map(String::as_str).collect();
        if correction.original_ids.is_empty() || originals.len() != correction.original_ids.len() {
            return Err(invalid(format!(
                "correction {} has no unique originals",
                correction.id
            )));
        }
        for id in &correction.original_ids {
            if active.remove(id.as_str()).is_none() {
                return Err(invalid(format!(
                    "correction {} refers to inactive interval {id}",
                    correction.id
                )));
            }
        }
        for replacement in &correction.replacements {
            if seen.contains(replacement.id.as_str())
                || active.contains_key(replacement.id.as_str())
            {
                return Err(invalid(format!(
                    "duplicate replacement interval id {}",
                    replacement.id
                )));
            }
            active.insert(&replacement.id, replacement);
            seen.insert(&replacement.id);
        }
    }
    let mut result: Vec<ReadingInterval> = active.into_values().cloned().collect();
    result.sort_by(interval_order);
    Ok(result)
}

fn unique<'a>(ids: impl Iterator<Item = &'a str>, label: &str) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        if id.is_empty() || !seen.insert(id) {
            return Err(invalid(format!("duplicate or empty {label} id")));
        }
    }
    Ok(())
}

/// Every rule a whole journal must satisfy.
pub fn validate(archive: &HistoryArchive) -> Result<()> {
    if archive.version != SCHEMA_VERSION {
        return Err(invalid("unsupported archive version"));
    }
    if !valid_date(archive.exported_at) {
        return Err(invalid(
            "archive export date is outside the supported range",
        ));
    }
    unique(archive.books.iter().map(|r| r.id.as_str()), "book")?;
    unique(archive.intervals.iter().map(|r| r.id.as_str()), "interval")?;
    unique(
        archive.corrections.iter().map(|r| r.id.as_str()),
        "correction",
    )?;
    unique(archive.goals.iter().map(|r| r.id.as_str()), "goal")?;
    unique(archive.events.iter().map(|r| r.id.as_str()), "event")?;
    unique(archive.progress.iter().map(|r| r.id.as_str()), "progress")?;
    unique(archive.merges.iter().map(|r| r.id.as_str()), "merge")?;
    let books: HashSet<&str> = archive.books.iter().map(|b| b.id.as_str()).collect();
    if archive
        .books
        .iter()
        .any(|book| validate_book(book).is_err())
    {
        return Err(invalid("book id, title, and observation date are required"));
    }
    for interval in archive.all_intervals() {
        if !books.contains(interval.book_id.as_str()) {
            return Err(invalid(format!(
                "interval {} refers to an unknown book",
                interval.id
            )));
        }
        validate_interval(interval)?;
    }
    if let Some(correction) = archive
        .corrections
        .iter()
        .find(|c| !valid_date(c.created_at))
    {
        return Err(invalid(format!(
            "invalid correction date {}",
            correction.id
        )));
    }
    if let Some(goal) = archive.goals.iter().find(|g| !valid_goal(g)) {
        return Err(invalid(format!("invalid goal {}", goal.id)));
    }
    let page_sources = page_source_index(archive.all_intervals());
    for event in &archive.events {
        validate_event(event)?;
        if event.is_typed() && !event.book_id.as_deref().is_some_and(|b| books.contains(b)) {
            return Err(invalid(format!(
                "typed event {} refers to an unknown book",
                event.id
            )));
        }
        if event.is_page_event() && !page_event_has_source_interval(event, &page_sources) {
            return Err(invalid(format!(
                "page event {} has no source session interval",
                event.id
            )));
        }
    }
    if let Some(progress) = archive
        .progress
        .iter()
        .find(|p| !books.contains(p.book_id.as_str()) || !valid_progress(p))
    {
        return Err(invalid(format!("invalid progress {}", progress.id)));
    }
    if let Some(merge) = archive.merges.iter().find(|m| {
        m.source_id == m.target_id
            || !books.contains(m.source_id.as_str())
            || !books.contains(m.target_id.as_str())
            || !valid_date(m.date)
    }) {
        return Err(invalid(format!("invalid merge {}", merge.id)));
    }
    let effective: Vec<ReadingInterval> = effective_intervals(archive)?
        .into_iter()
        .filter(|i| !is_page_marker(i))
        .collect();
    if let Some(pair) = effective
        .windows(2)
        .find(|pair| pair[0].end > pair[1].start)
    {
        return Err(invalid(format!(
            "intervals {} and {} overlap",
            pair[0].id, pair[1].id
        )));
    }
    Ok(())
}

/// `lhs` with the rows of `rhs` it lacks. A row both have must encode identically; a book both have
/// takes the later observation and conflicts when the observations are simultaneous but differ.
pub fn merged(lhs: &HistoryArchive, rhs: &HistoryArchive) -> Result<HistoryArchive> {
    let mut result = lhs.clone();
    let mut books: HashMap<String, BookRecord> = lhs
        .books
        .iter()
        .map(|b| (b.id.clone(), b.clone()))
        .collect();
    for imported in &rhs.books {
        let Some(existing) = books.get(&imported.id) else {
            books.insert(imported.id.clone(), imported.clone());
            continue;
        };
        if substantive_book(existing) == substantive_book(imported) {
            continue;
        }
        if imported.observed_at > existing.observed_at {
            books.insert(imported.id.clone(), imported.clone());
        } else if imported.observed_at == existing.observed_at {
            return Err(ReadingStoreError::Conflict(format!(
                "book id {} has conflicting metadata at the same observation time",
                imported.id
            )));
        }
    }
    let mut books: Vec<BookRecord> = books.into_values().collect();
    books.sort_by(|a, b| a.id.cmp(&b.id));
    result.books = books;
    result.intervals = merge_rows(&lhs.intervals, &rhs.intervals, "interval")?;
    result.corrections = merge_rows(&lhs.corrections, &rhs.corrections, "correction")?;
    result.goals = merge_rows(&lhs.goals, &rhs.goals, "goal")?;
    result.events = merge_rows(&lhs.events, &rhs.events, "event")?;
    result.progress = merge_rows(&lhs.progress, &rhs.progress, "progress")?;
    result.merges = merge_rows(&lhs.merges, &rhs.merges, "merge")?;
    Ok(result)
}

fn merge_rows<T: Row>(lhs: &[T], rhs: &[T], label: &str) -> Result<Vec<T>> {
    let mut result = lhs.to_vec();
    let mut positions: HashMap<String, usize> = lhs
        .iter()
        .enumerate()
        .map(|(offset, row)| (row.row_id().to_owned(), offset))
        .collect();
    for row in rhs {
        let key = row.row_id();
        if let Some(&position) = positions.get(key) {
            if !codec::canonically_equal(&result[position], row)? {
                return Err(ReadingStoreError::Conflict(format!(
                    "{label} id {key} has different content"
                )));
            }
        } else {
            positions.insert(key.to_owned(), result.len());
            result.push(row.clone());
        }
    }
    Ok(result)
}
