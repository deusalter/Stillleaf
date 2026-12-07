//! History, Timeline and Reviews: the journal's read-back screens, plus the reader's own edits from
//! them (a rating, a written review, "Mark as finished").
//!
//! Every number comes from the Mac's rules in `stillleaf-rules` (`HistoryAtlasPeriod`,
//! `CalendarNavigation`, `BookHistory`), prepared the way `HistoryPresentation.swift` prepares them.
//! This module only reshapes their output for the page; the page never re-derives a rule. Edits are
//! the same audit events, with the same details, as `AppModel.saveRating`, `saveReview` and
//! `markFinished`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use stillleaf_core::{
    AudiobookProgress, AuditEvent, BookCompletionEvidence, BookFormat, BookRatingEvidence,
    BookRecord, BookReviewEvidence, HistoryArchive, IntervalCorrection, IntervalDisposition,
    ReadingInterval, ReadingMode, ReadingStore, SwiftDate,
};
use stillleaf_rules::pages::PageStatistics;
use stillleaf_rules::text::ordered_by_key;
use stillleaf_rules::{
    AtlasYearRow, BookHistory, CalendarNavigation, CalendarScale, DailyGoalProgress,
    FinishedBookEntry, HistoryAtlasPeriod, HistoryAtlasSource, MergeResolver, ReadingGoals,
    ReadingStatistics, ZoneCalendar,
};
use tauri::State;

/// `Date` ordering; NaN compares equal, as Foundation sorts it.
fn cmp_dates(lhs: SwiftDate, rhs: SwiftDate) -> std::cmp::Ordering {
    lhs.partial_cmp(&rhs).unwrap_or(std::cmp::Ordering::Equal)
}

use crate::library::Library;
use crate::tracker::Tracker;

/// The Mac's `RatingSelection` and `saveReview` limits.
const REVIEW_LIMIT: usize = 50_000;
/// The Stillleaf theme has three chart colours (`Theme.swift`); the page holds them as CSS tokens.
const CHART_COLOURS: u64 = 3;
/// History's locale key only distinguishes cached periods; Windows formats dates in the page.
const LOCALE: &str = "en_US_POSIX";

/// History's place in the calendar. It survives switching screens, as the Mac's `@State` does, and
/// keeps `CalendarNavigation`'s preferred day across month moves (January 31 → February 29 → March 31).
#[derive(Default)]
pub struct HistoryNavigation(Mutex<Option<CalendarNavigation>>);

// --- Shared shapes ----------------------------------------------------------------------------------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BookLabel {
    title: String,
    author: Option<String>,
    cover: Option<String>,
    audiobook: bool,
    /// Index into the theme's chart colours, hashed from the id as `AtlasStyle.book` does.
    colour: u64,
}

fn book_label(book: &BookRecord, covers: &HashMap<String, String>) -> BookLabel {
    BookLabel {
        title: book.title.clone(),
        author: book.author.clone().filter(|a| !a.trim().is_empty()),
        cover: covers.get(&book.id).cloned(),
        audiobook: book.resolved_format() == BookFormat::Audiobook,
        colour: chart_colour(&book.id),
    }
}

/// `AtlasStyle.book`: FNV-1a over the id's UTF-8, modulo the theme's chart colours.
pub fn chart_colour(id: &str) -> u64 {
    let hash = id
        .bytes()
        .fold(14_695_981_039_346_656_037u64, |hash, byte| {
            (hash ^ byte as u64).wrapping_mul(1_099_511_628_211)
        });
    hash % CHART_COLOURS
}

/// `AudiobookProgress.description`: `H:MM:SS / H:MM:SS`.
fn position_text(progress: &AudiobookProgress) -> String {
    let stamp = |seconds: f64| {
        if !seconds.is_finite() || seconds < 0.0 {
            return "\u{2014}".to_owned();
        }
        let value = seconds as i64;
        format!("{}:{:02}:{:02}", value / 3600, value / 60 % 60, value % 60)
    };
    format!(
        "{} / {}",
        stamp(progress.position_seconds),
        stamp(progress.duration_seconds)
    )
}

/// The page's book lookup: every book in the journal, by id.
fn book_labels(
    books: &[BookRecord],
    covers: &HashMap<String, String>,
) -> BTreeMap<String, BookLabel> {
    books
        .iter()
        .map(|book| (book.id.clone(), book_label(book, covers)))
        .collect()
}

/// `HistoryPresentation`: the first interval of each session a correction split in two, so the
/// display grouping keeps a deliberate split apart.
pub fn session_break_ids(
    corrections: &[IntervalCorrection],
    intervals: &[ReadingInterval],
) -> HashSet<String> {
    let mut split_sessions: HashSet<&str> = HashSet::new();
    for correction in corrections {
        let sessions: HashSet<&str> = correction
            .replacements
            .iter()
            .map(|r| r.session_id.as_str())
            .collect();
        if sessions.len() <= 1 {
            continue;
        }
        let mut ordered: Vec<&ReadingInterval> = correction.replacements.iter().collect();
        ordered.sort_by(|l, r| cmp_dates(l.start, r.start));
        split_sessions.extend(ordered.iter().skip(1).map(|r| r.session_id.as_str()));
    }
    split_sessions
        .into_iter()
        .filter_map(|session| {
            intervals
                .iter()
                .filter(|i| i.session_id == session)
                .min_by(|l, r| cmp_dates(l.start, r.start))
                .map(|i| i.id.clone())
        })
        .collect()
}

/// `HistoryPresentation.init`'s atlas source: books by title, intervals and events newest first.
fn atlas_source(archive: &HistoryArchive, effective: &[ReadingInterval]) -> HistoryAtlasSource {
    let intervals = ordered_by_key(effective, |i| i.start, true);
    let events = ordered_by_key(&archive.events, |e| e.date, true);
    let progress = ordered_by_key(&archive.progress, |p| p.observed_at, true);
    let page_evidence = PageStatistics::snapshot(&events, &intervals, &archive.merges);
    let finished = BookHistory::completed_books(&archive.books, &archive.events);
    let breaks = session_break_ids(&archive.corrections, &intervals);
    HistoryAtlasSource::new(
        &archive.books,
        intervals,
        events,
        progress,
        archive.merges.clone(),
        finished,
        page_evidence,
        &breaks,
    )
}

// --- History ---------------------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookTime {
    id: String,
    seconds: f64,
    pages: i64,
    /// The recorded audiobook position on that day, from that edition's own evidence.
    position: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayCell {
    key: String,
    date: SwiftDate,
    future: bool,
    seconds: f64,
    pages: i64,
    /// Books with credited time or qualified pages that day, by id.
    books: Vec<BookTime>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthCell {
    key: String,
    in_month: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Span {
    start: SwiftDate,
    end: SwiftDate,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lane {
    id: String,
    seconds: f64,
    spans: Vec<Span>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPart {
    /// The effective interval this part shows, for corrections; its own bounds may cross midnight.
    interval_id: String,
    interval_start: SwiftDate,
    interval_end: SwiftDate,
    start: SwiftDate,
    end: SwiftDate,
    seconds: f64,
    disposition: IntervalDisposition,
    mode: ReadingMode,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// The recorded sessions this group shows; deleting the group deletes each of them.
    session_ids: Vec<String>,
    book_id: String,
    /// Clipped to the day.
    start: SwiftDate,
    end: SwiftDate,
    credited_seconds: f64,
    pages: i64,
    manual_pages: i64,
    listening: bool,
    position: Option<String>,
    /// How the time was recorded: automatic, manual, imported or listening, in first-seen order.
    modes: Vec<ReadingMode>,
    parts: Vec<SessionPart>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedSlice {
    book_id: String,
    start: SwiftDate,
    end: SwiftDate,
    seconds: f64,
}

/// One civil day in detail: the Day scale, and the Month scale's selected day.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayDetail {
    key: String,
    date: SwiftDate,
    future: bool,
    books: Vec<BookTime>,
    sessions: Vec<Session>,
    lanes: Vec<Lane>,
    plot_start: SwiftDate,
    plot_end: SwiftDate,
    ticks: Vec<SwiftDate>,
    excluded: Vec<ExcludedSlice>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct YearMonth {
    date: SwiftDate,
    position: f64,
    future: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct YearView {
    months: Vec<YearMonth>,
    rows: Vec<AtlasYearRow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryView {
    scale: CalendarScale,
    timezone_id: String,
    anchor: SwiftDate,
    period_start: SwiftDate,
    period_end: SwiftDate,
    /// The period's last civil day, for the week heading.
    period_last_day: SwiftDate,
    today: String,
    can_move_forward: bool,
    pages: i64,
    credited_seconds: f64,
    active_days: i64,
    /// The Day scale's goal progress for that day.
    goal: Option<DailyGoalProgress>,
    books: BTreeMap<String, BookLabel>,
    credited_book_ids: Vec<String>,
    seconds_by_book: BTreeMap<String, f64>,
    pages_by_book: BTreeMap<String, i64>,
    /// Week and Month: every day in the period.
    days: Vec<DayCell>,
    month_cells: Vec<MonthCell>,
    /// Day: the day; Month: the selected day.
    detail: Option<DayDetail>,
    year: Option<YearView>,
}

/// A navigation request from the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HistoryAction {
    Current,
    Previous,
    Next,
    Today,
    Scale(CalendarScale),
    Select(SwiftDate, CalendarScale),
}

impl HistoryAction {
    fn parse(action: &str, scale: Option<&str>, date: Option<f64>) -> Result<Self, String> {
        let scale = scale
            .map(|s| {
                CalendarScale::ALL
                    .into_iter()
                    .find(|c| c.id() == s)
                    .ok_or_else(|| format!("Unknown History scale {s}."))
            })
            .transpose()?;
        Ok(match action {
            "current" => Self::Current,
            "previous" => Self::Previous,
            "next" => Self::Next,
            "today" => Self::Today,
            "scale" => Self::Scale(scale.ok_or("Choose a History scale.")?),
            "select" => {
                let date = date
                    .filter(|d| d.is_finite())
                    .map(SwiftDate::from_json_millis)
                    .ok_or("Choose a date.")?;
                Self::Select(date, scale.ok_or("Choose a History scale.")?)
            }
            other => return Err(format!("Unknown History action {other}.")),
        })
    }
}

fn can_move_forward(navigation: &CalendarNavigation, now: SwiftDate) -> bool {
    let current = CalendarNavigation::new(navigation.timezone_id(), now, navigation.scale());
    navigation.period_start() < current.period_start()
}

/// Applies a request as `HistoryView` and `HistoryNavigationControls` do: Next stops at the current
/// period, and a future day never opens.
pub fn navigate(navigation: &mut CalendarNavigation, action: HistoryAction, now: SwiftDate) {
    match action {
        HistoryAction::Current => {}
        HistoryAction::Previous => navigation.move_by(-1),
        HistoryAction::Next => {
            if can_move_forward(navigation, now) {
                navigation.move_by(1);
            }
        }
        HistoryAction::Today => navigation.go_to_today(now),
        HistoryAction::Scale(scale) => navigation.set_scale(scale),
        HistoryAction::Select(date, scale) => {
            if date <= navigation.calendar().start_of_day(now).adding(86_399.999) {
                navigation.select(date, Some(scale));
            }
        }
    }
}

fn day_books(period: &HistoryAtlasPeriod, key: &str) -> Vec<BookTime> {
    let Some(day) = period.days_by_key.get(key) else {
        return vec![];
    };
    day.book_ids
        .iter()
        .map(|id| BookTime {
            id: id.clone(),
            seconds: day
                .day
                .books
                .iter()
                .find(|b| b.book_id == *id)
                .map_or(0.0, |b| b.credited_seconds),
            pages: day.pages_by_book.get(id).copied().unwrap_or(0),
            position: day.positions_by_book.get(id).map(position_text),
        })
        .collect()
}

/// The Day scale's lanes, sessions and excluded records (`AtlasDayView`).
fn day_detail(
    source: &HistoryAtlasSource,
    timezone_id: &str,
    date: SwiftDate,
    now: SwiftDate,
    books: Vec<BookTime>,
) -> DayDetail {
    let navigation = CalendarNavigation::new(timezone_id, date, CalendarScale::Day);
    let calendar = navigation.calendar();
    let period = navigation.period();
    let key = navigation.day_key(period.start);
    let future = period.start > calendar.start_of_day(now);
    let prepared = HistoryAtlasPeriod::new(source, &navigation, now, LOCALE);
    let lanes = prepared
        .day_book_ids
        .iter()
        .map(|id| {
            let row = prepared.display_slices_by_book.get(id);
            Lane {
                id: id.clone(),
                seconds: row.into_iter().flatten().fold(0.0, |total, slice| {
                    if slice.interval.disposition == IntervalDisposition::Credited {
                        total + slice.seconds
                    } else {
                        total
                    }
                }),
                spans: row
                    .into_iter()
                    .flatten()
                    .map(|s| Span {
                        start: s.start,
                        end: s.end,
                    })
                    .collect(),
            }
        })
        .collect();
    // Lanes start at 6 AM unless reading began earlier, then run to midnight.
    let six = calendar.set_time(period.start, 6, 0, 0);
    let first = prepared.display_start.unwrap_or(six);
    let plot_start = if first < six { period.start } else { six };
    let plot_end = period.end();
    let mut ticks = vec![];
    let mut cursor = plot_start;
    while cursor <= plot_end {
        ticks.push(cursor);
        cursor = cursor.adding(3.0 * 3600.0);
    }
    if ticks.last() != Some(&plot_end) {
        ticks.push(plot_end);
    }
    let period_end = period.end();
    let sessions = prepared
        .sessions
        .iter()
        .map(|s| {
            let mut modes: Vec<ReadingMode> = vec![];
            for interval in &s.session.intervals {
                if !modes.contains(&interval.mode) {
                    modes.push(interval.mode);
                }
            }
            Session {
                session_ids: {
                    let mut ids: Vec<String> = vec![];
                    for interval in &s.session.intervals {
                        if !ids.contains(&interval.session_id) {
                            ids.push(interval.session_id.clone());
                        }
                    }
                    ids
                },
                book_id: s.session.book_id.clone(),
                start: if s.session.start > period.start {
                    s.session.start
                } else {
                    period.start
                },
                end: if s.session.end < period_end {
                    s.session.end
                } else {
                    period_end
                },
                credited_seconds: s.credited_seconds,
                pages: s.pages,
                manual_pages: s.manual_pages,
                listening: s.listening,
                position: s.position.as_ref().map(position_text),
                modes,
                parts: s
                    .slices
                    .iter()
                    .map(|slice| SessionPart {
                        interval_id: slice.interval.id.clone(),
                        interval_start: slice.interval.start,
                        interval_end: slice.interval.end,
                        start: slice.start,
                        end: slice.end,
                        seconds: slice.seconds,
                        disposition: slice.interval.disposition,
                        mode: slice.interval.mode,
                    })
                    .collect(),
            }
        })
        .collect();
    let excluded = prepared
        .slices
        .iter()
        .filter(|s| s.interval.disposition == IntervalDisposition::Excluded)
        .map(|s| ExcludedSlice {
            book_id: s.book_id.clone(),
            start: s.start,
            end: s.end,
            seconds: s.seconds,
        })
        .collect();
    let books = if books.is_empty() {
        day_books(&prepared, &key)
    } else {
        books
    };
    DayDetail {
        key,
        date: period.start,
        future,
        books,
        sessions,
        lanes,
        plot_start,
        plot_end,
        ticks,
        excluded,
    }
}

/// One History period, prepared from the committed journal.
pub fn history(
    store: &mut ReadingStore,
    navigation: &CalendarNavigation,
    now: SwiftDate,
    covers: &HashMap<String, String>,
) -> Result<HistoryView, String> {
    let archive = store.archive().map_err(|e| e.to_string())?;
    let effective = store.effective_intervals().map_err(|e| e.to_string())?;
    let source = atlas_source(&archive, &effective);
    let prepared = HistoryAtlasPeriod::new(&source, navigation, now, LOCALE);
    let calendar = navigation.calendar();
    let timezone_id = navigation.timezone_id().to_owned();
    let today_start = calendar.start_of_day(now);
    let period = navigation.period();
    let scale = navigation.scale();

    let days = if matches!(scale, CalendarScale::Week | CalendarScale::Month) {
        prepared
            .days
            .iter()
            .map(|day| DayCell {
                key: day.key.clone(),
                date: day.date,
                future: day.date > today_start,
                seconds: day.credited_seconds(),
                pages: prepared.days_by_key.get(&day.key).map_or(0, |d| d.pages),
                books: day_books(&prepared, &day.key),
            })
            .collect()
    } else {
        vec![]
    };
    let month_cells = if scale == CalendarScale::Month {
        navigation
            .month_cells()
            .into_iter()
            .map(|cell| MonthCell {
                key: navigation.day_key(cell.date),
                in_month: cell.is_in_month,
            })
            .collect()
    } else {
        vec![]
    };
    let detail = match scale {
        CalendarScale::Day => Some(day_detail(
            &source,
            &timezone_id,
            navigation.anchor(),
            now,
            vec![],
        )),
        CalendarScale::Month => {
            let key = navigation.day_key(navigation.anchor());
            Some(day_detail(
                &source,
                &timezone_id,
                navigation.anchor(),
                now,
                day_books(&prepared, &key),
            ))
        }
        _ => None,
    };
    let goal = (scale == CalendarScale::Day).then(|| {
        let key = ReadingStatistics::day_key(period.start, &timezone_id);
        let seconds = ReadingStatistics::daily(
            &effective,
            &archive.goals,
            &timezone_id,
            period.start,
            period.start,
        )
        .into_iter()
        .find(|d| d.day == key)
        .map_or(0.0, |d| d.credited_seconds);
        let pages = source
            .page_evidence
            .daily(&archive.goals, &timezone_id, period.start, period.start)
            .into_iter()
            .find(|d| d.day == key)
            .map_or(0, |d| d.pages);
        ReadingGoals::daily(&key, pages, seconds, &archive.goals)
    });
    let year = (scale == CalendarScale::Year).then(|| YearView {
        months: navigation
            .year_months()
            .into_iter()
            .zip(prepared.month_positions.iter())
            .map(|(date, position)| YearMonth {
                date,
                position: *position,
                future: date > now,
            })
            .collect(),
        rows: prepared.year_rows.clone(),
    });
    Ok(HistoryView {
        scale,
        anchor: navigation.anchor(),
        period_start: period.start,
        period_end: period.end(),
        period_last_day: calendar.add_days(period.end(), -1),
        today: navigation.day_key(now),
        can_move_forward: can_move_forward(navigation, now),
        pages: prepared.pages,
        credited_seconds: prepared.credited_seconds,
        active_days: prepared.active_days,
        goal,
        books: book_labels(&archive.books, covers),
        credited_book_ids: prepared.credited_book_ids.clone(),
        seconds_by_book: prepared.seconds_by_book.clone(),
        pages_by_book: prepared.pages_by_book.clone(),
        days,
        month_cells,
        detail,
        year,
        timezone_id,
    })
}

// --- Timeline --------------------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineEntry {
    id: String,
    title: String,
    author: Option<String>,
    finished_at: Option<SwiftDate>,
    started_at: Option<SwiftDate>,
    /// "Imported history" or the evidence's own source, as the Mac's row shows it.
    source: String,
    rating: Option<f64>,
    cover: Option<String>,
    audiobook: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineYear {
    year: i64,
    entries: Vec<TimelineEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Timeline {
    timezone_id: String,
    years: Vec<TimelineYear>,
    undated: Vec<TimelineEntry>,
}

/// `FinishedBookTimeline`: confirmed finishes newest first, by year in the calendar zone, then the
/// completions that have no finish date.
pub fn timeline(
    store: &mut ReadingStore,
    timezone_id: &str,
    covers: &HashMap<String, String>,
) -> Result<Timeline, String> {
    let archive = store.archive().map_err(|e| e.to_string())?;
    let events = ordered_by_key(&archive.events, |e| e.date, true);
    let ratings = BookHistory::ratings(&events);
    let books: HashMap<&str, &BookRecord> =
        archive.books.iter().map(|b| (b.id.as_str(), b)).collect();
    let calendar = ZoneCalendar::display(timezone_id);
    let mut years: Vec<TimelineYear> = vec![];
    let mut undated = vec![];
    for entry in BookHistory::completed_books(&archive.books, &archive.events) {
        let book = books.get(entry.id.as_str());
        let row = TimelineEntry {
            rating: ratings.get(&entry.id).copied(),
            cover: covers.get(&entry.id).cloned(),
            audiobook: book.is_some_and(|b| b.resolved_format() == BookFormat::Audiobook),
            source: if entry.imported {
                "Imported history".to_owned()
            } else {
                entry.source.clone()
            },
            id: entry.id,
            title: entry.title,
            author: entry.author.filter(|a| !a.trim().is_empty()),
            finished_at: entry.finished_at,
            started_at: entry.started_at,
        };
        match row.finished_at {
            // Already newest first, so years arrive in descending order.
            Some(date) => {
                let year = calendar.components(date).year;
                match years.last_mut() {
                    Some(group) if group.year == year => group.entries.push(row),
                    _ => years.push(TimelineYear {
                        year,
                        entries: vec![row],
                    }),
                }
            }
            None => undated.push(row),
        }
    }
    Ok(Timeline {
        timezone_id: timezone_id.to_owned(),
        years,
        undated,
    })
}

// --- Reviews and ratings ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewBook {
    id: String,
    title: String,
    author: Option<String>,
    cover: Option<String>,
    audiobook: bool,
    rating: Option<f64>,
    review: Option<String>,
    /// The latest review save, or else the latest rating, for ordering.
    updated_at: Option<SwiftDate>,
    review_updated_at: Option<SwiftDate>,
    finished: Option<FinishedBookEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reviews {
    timezone_id: String,
    /// Every Library book (merged editions under their canonical record), by title.
    books: Vec<ReviewBook>,
}

/// The latest `bookReviewed` or `bookRated` event per book; equal dates go to the later row, as the
/// Mac's `bookReviewDates` has them.
fn latest_dates(events: &[AuditEvent], kind: &str) -> HashMap<String, SwiftDate> {
    let mut latest: HashMap<String, SwiftDate> = HashMap::new();
    for event in events {
        let typed = match kind {
            "bookReviewed" => event.review.is_some(),
            _ => event.rating.is_some(),
        };
        let Some(id) = event.book_id.as_deref() else {
            continue;
        };
        if event.kind != kind || !typed {
            continue;
        }
        if latest.get(id).is_none_or(|date| *date <= event.date) {
            latest.insert(id.to_owned(), event.date);
        }
    }
    latest
}

pub fn reviews(
    store: &mut ReadingStore,
    timezone_id: &str,
    covers: &HashMap<String, String>,
) -> Result<Reviews, String> {
    let archive = store.archive().map_err(|e| e.to_string())?;
    let events = ordered_by_key(&archive.events, |e| e.date, true);
    let ratings = BookHistory::ratings(&events);
    let review_dates = latest_dates(&archive.events, "bookReviewed");
    let rating_dates = latest_dates(&archive.events, "bookRated");
    let finished: HashMap<String, FinishedBookEntry> =
        BookHistory::completed_books(&archive.books, &archive.events)
            .into_iter()
            .map(|e| (e.id.clone(), e))
            .collect();
    let resolver = MergeResolver::new(&archive.merges);
    let mut books: Vec<ReviewBook> = archive
        .books
        .iter()
        .filter(|book| resolver.resolve(&book.id) == book.id)
        .map(|book| {
            let review = BookHistory::review(&book.id, &archive.events).filter(|t| !t.is_empty());
            let rating = ratings.get(&book.id).copied();
            let review_updated_at = review.as_ref().and(review_dates.get(&book.id).copied());
            let rating_updated_at = rating.and(rating_dates.get(&book.id).copied());
            let label = book_label(book, covers);
            ReviewBook {
                id: book.id.clone(),
                title: label.title,
                author: label.author,
                cover: label.cover,
                audiobook: label.audiobook,
                rating,
                review,
                updated_at: review_updated_at.or(rating_updated_at),
                review_updated_at,
                finished: finished.get(&book.id).cloned(),
            }
        })
        .collect();
    books.sort_by(|l, r| {
        stillleaf_rules::text::localized_standard_compare(&l.title, &r.title)
            .then_with(|| l.id.cmp(&r.id))
    });
    Ok(Reviews {
        timezone_id: timezone_id.to_owned(),
        books,
    })
}

fn known_book(archive: &HistoryArchive, id: &str) -> bool {
    archive.books.iter().any(|b| b.id == id)
}

/// `AppModel.saveRating`: zero to five in quarter steps; `None` clears.
pub fn save_rating(
    store: &mut ReadingStore,
    book_id: &str,
    rating: Option<f64>,
    now: SwiftDate,
) -> Result<(), String> {
    let archive = store.archive().map_err(|e| e.to_string())?;
    let valid = rating
        .is_none_or(|r| r.is_finite() && (0.0..=5.0).contains(&r) && (r * 4.0).round() == r * 4.0);
    if !known_book(&archive, book_id) || !valid {
        return Err("Choose a rating from 0 to 5 in quarter-star steps.".into());
    }
    let detail = if rating.is_none() {
        "Rating cleared by the reader."
    } else {
        "Rating chosen by the reader."
    };
    let mut event = AuditEvent::new(now, "bookRated", detail);
    event.book_id = Some(book_id.to_owned());
    event.rating = Some(BookRatingEvidence { value: rating });
    store
        .append_event(&event)
        .map_err(|e| format!("The rating could not be saved: {e}"))
}

/// `AppModel.saveReview`: trimmed, at most 50,000 characters; empty or `None` clears.
pub fn save_review(
    store: &mut ReadingStore,
    book_id: &str,
    text: Option<String>,
    now: SwiftDate,
) -> Result<(), String> {
    let archive = store.archive().map_err(|e| e.to_string())?;
    let too_long = text
        .as_deref()
        .is_some_and(|t| t.chars().count() > REVIEW_LIMIT);
    if !known_book(&archive, book_id) || too_long {
        return Err("Keep your review within 50,000 characters.".into());
    }
    let review = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    let detail = if review.is_none() {
        "Written review cleared by the reader."
    } else {
        "Local written review saved by the reader."
    };
    let mut event = AuditEvent::new(now, "bookReviewed", detail);
    event.book_id = Some(book_id.to_owned());
    event.review = Some(BookReviewEvidence { text: review });
    store
        .append_event(&event)
        .map_err(|e| format!("The review could not be saved: {e}"))
}

/// `AppModel.markFinished`: the canonical book, finished now, unless it is already finished.
pub fn mark_finished(
    store: &mut ReadingStore,
    book_id: &str,
    now: SwiftDate,
) -> Result<FinishedBookEntry, String> {
    let archive = store.archive().map_err(|e| e.to_string())?;
    let canonical = MergeResolver::new(&archive.merges).resolve(book_id);
    if !known_book(&archive, &canonical) {
        return Err("This book is no longer in your library.".into());
    }
    let finished = |archive: &HistoryArchive| {
        BookHistory::completed_books(&archive.books, &archive.events)
            .into_iter()
            .find(|e| e.id == canonical)
    };
    if let Some(existing) = finished(&archive) {
        return Ok(existing);
    }
    let mut event = AuditEvent::new(now, "bookCompleted", "Marked finished by the reader.");
    event.book_id = Some(canonical.clone());
    event.completion = Some(BookCompletionEvidence {
        started_at: None,
        finished_at: Some(now),
        source: "You".into(),
        imported: false,
    });
    store
        .append_event(&event)
        .map_err(|e| format!("The book could not be marked finished: {e}"))?;
    let archive = store.archive().map_err(|e| e.to_string())?;
    finished(&archive).ok_or_else(|| "The book could not be marked finished.".into())
}

// --- Commands --------------------------------------------------------------------------------------

/// Cover URLs by book id, from the Library's own (managed, local-only) covers.
fn covers(library: &Library) -> Result<HashMap<String, String>, String> {
    let snapshot = serde_json::to_value(library.snapshot()?).map_err(|e| e.to_string())?;
    Ok(snapshot["books"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|book| {
            Some((
                book["id"].as_str()?.to_owned(),
                book["cover"].as_str()?.to_owned(),
            ))
        })
        .collect())
}

#[tauri::command]
pub fn history_view(
    library: State<'_, Arc<Library>>,
    tracker: State<'_, Arc<Tracker>>,
    navigation: State<'_, HistoryNavigation>,
    action: String,
    scale: Option<String>,
    date: Option<f64>,
) -> Result<HistoryView, String> {
    let action = HistoryAction::parse(&action, scale.as_deref(), date)?;
    let timezone_id = tracker.status().timezone_id;
    let now = SwiftDate::now();
    let covers = covers(&library)?;
    let mut state = navigation.0.lock().unwrap();
    let navigation = state.get_or_insert_with(|| {
        #[allow(unused_mut)]
        let mut navigation = CalendarNavigation::new(&timezone_id, now, CalendarScale::Month);
        #[cfg(debug_assertions)]
        debug_start(&mut navigation);
        navigation
    });
    navigation.set_timezone_id(&timezone_id);
    navigate(navigation, action, now);
    library.with_store(|store| history(store, navigation, now, &covers))
}

#[tauri::command]
pub fn finished_timeline(
    library: State<'_, Arc<Library>>,
    tracker: State<'_, Arc<Tracker>>,
) -> Result<Timeline, String> {
    let timezone_id = tracker.status().timezone_id;
    let covers = covers(&library)?;
    library.with_store(|store| timeline(store, &timezone_id, &covers))
}

#[tauri::command]
pub fn book_reviews(
    library: State<'_, Arc<Library>>,
    tracker: State<'_, Arc<Tracker>>,
) -> Result<Reviews, String> {
    let timezone_id = tracker.status().timezone_id;
    let covers = covers(&library)?;
    library.with_store(|store| reviews(store, &timezone_id, &covers))
}

#[tauri::command]
pub fn save_book_rating(
    library: State<'_, Arc<Library>>,
    book_id: String,
    rating: Option<f64>,
) -> Result<(), String> {
    library.with_store(|store| save_rating(store, &book_id, rating, SwiftDate::now()))
}

#[tauri::command]
pub fn save_book_review(
    library: State<'_, Arc<Library>>,
    book_id: String,
    text: Option<String>,
) -> Result<(), String> {
    library.with_store(|store| save_review(store, &book_id, text, SwiftDate::now()))
}

#[tauri::command]
pub fn mark_book_finished(
    library: State<'_, Arc<Library>>,
    book_id: String,
) -> Result<FinishedBookEntry, String> {
    library.with_store(|store| mark_finished(store, &book_id, SwiftDate::now()))
}

/// Development only: the screen to open at launch (`STILLLEAF_START_VIEW`), and a window size
/// (`STILLLEAF_WINDOW_SIZE=760x900`), for screenshots. Release builds answer `None`.
#[tauri::command]
pub fn start_view(window: tauri::WebviewWindow) -> Option<String> {
    #[cfg(debug_assertions)]
    {
        if let Some((width, height)) =
            std::env::var("STILLLEAF_WINDOW_SIZE")
                .ok()
                .and_then(|size| {
                    let (w, h) = size.split_once('x')?;
                    Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?))
                })
        {
            let _ = window.set_size(tauri::LogicalSize::new(width, height));
        }
        std::env::var("STILLLEAF_START_VIEW").ok()
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = window;
        None
    }
}

/// Development only: History's first period (`STILLLEAF_HISTORY_START=day:2026-12-03`).
#[cfg(debug_assertions)]
fn debug_start(navigation: &mut CalendarNavigation) {
    let Ok(start) = std::env::var("STILLLEAF_HISTORY_START") else {
        return;
    };
    let (scale, day) = start.split_once(':').unwrap_or((start.as_str(), ""));
    let Some(scale) = CalendarScale::ALL.into_iter().find(|s| s.id() == scale) else {
        return;
    };
    let parts: Vec<i64> = day.split('-').filter_map(|p| p.parse().ok()).collect();
    if let [year, month, day] = parts[..] {
        let date = navigation.calendar().date_from(year, month, day, 12, 0, 0);
        navigation.select(date, Some(scale));
    } else {
        navigation.set_scale(scale);
    }
}

/// Development only: imports a journal archive (`STILLLEAF_IMPORT_JSON`) into a fresh store, so the
/// journal screens can be looked at on throwaway data.
#[cfg(debug_assertions)]
pub fn import_sample(library: &Library) -> Result<(), String> {
    let Some(path) = std::env::var_os("STILLLEAF_IMPORT_JSON") else {
        return Ok(());
    };
    library.with_store(|store| {
        let empty = store.archive().map_err(|e| e.to_string())?.books.is_empty();
        if empty {
            store.import_json(&path).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use stillleaf_core::BookMerge;

    struct TempStore {
        directory: std::path::PathBuf,
        store: ReadingStore,
    }

    impl TempStore {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "stillleaf-journal-views-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&directory).unwrap();
            let store = ReadingStore::open(directory.join("history.sqlite")).unwrap();
            TempStore { directory, store }
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    // 2026-03-10 12:00:00 UTC.
    fn date(offset_seconds: f64) -> SwiftDate {
        SwiftDate::from_unix(1_773_144_000.0 + offset_seconds)
    }

    fn book(store: &mut ReadingStore, id: &str, title: &str) {
        let record = BookRecord::new(id, title, "stillleaf-epub", date(-86_400.0 * 400.0));
        store.save_book(&record).unwrap();
    }

    fn interval(id: &str, session: &str, start: f64, end: f64) -> ReadingInterval {
        ReadingInterval {
            id: id.into(),
            session_id: session.into(),
            book_id: "epub:a".into(),
            start: date(start),
            end: date(end),
            duration: end - start,
            timezone_id: "Europe/London".into(),
            mode: ReadingMode::Automatic,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        }
    }

    #[test]
    fn chart_colour_is_fnv1a_modulo_three() {
        // FNV-1a 64 of "" is the offset basis; of "a" is 0xaf63dc4c8601ec8c.
        assert_eq!(chart_colour(""), 14_695_981_039_346_656_037 % 3);
        assert_eq!(chart_colour("a"), 0xaf63_dc4c_8601_ec8c % 3);
    }

    #[test]
    fn audiobook_positions_read_as_the_mac_writes_them() {
        let progress = AudiobookProgress {
            position_seconds: 3_725.9,
            duration_seconds: 36_000.0,
        };
        assert_eq!(position_text(&progress), "1:02:05 / 10:00:00");
    }

    #[test]
    fn only_splits_across_sessions_break_display_groups() {
        let first = interval("A", "S1", 0.0, 600.0);
        let second = interval("B", "S2", 600.0, 1_200.0);
        let later = interval("C", "S2", 1_200.0, 1_800.0);
        let split = IntervalCorrection {
            id: "X".into(),
            created_at: date(2_000.0),
            original_ids: vec!["O".into()],
            replacements: vec![second.clone(), first.clone()],
            reason: "Split".into(),
        };
        let same_session = IntervalCorrection {
            replacements: vec![first.clone()],
            ..split.clone()
        };
        let intervals = vec![later, second, first];
        let breaks = session_break_ids(&[split, same_session], &intervals);
        assert_eq!(breaks, HashSet::from(["B".to_owned()]));
    }

    #[test]
    fn history_actions_parse_and_never_open_the_future() {
        assert_eq!(
            HistoryAction::parse("scale", Some("year"), None),
            Ok(HistoryAction::Scale(CalendarScale::Year))
        );
        assert!(HistoryAction::parse("scale", Some("decade"), None).is_err());
        assert!(HistoryAction::parse("select", Some("day"), None).is_err());
        let now = date(0.0);
        let mut navigation = CalendarNavigation::new("Europe/London", now, CalendarScale::Month);
        navigate(&mut navigation, HistoryAction::Next, now);
        assert_eq!(navigation.anchor(), now, "Next stops at the current month");
        navigate(
            &mut navigation,
            HistoryAction::Select(date(3.0 * 86_400.0), CalendarScale::Day),
            now,
        );
        assert_eq!(navigation.scale(), CalendarScale::Month);
        navigate(&mut navigation, HistoryAction::Previous, now);
        navigate(&mut navigation, HistoryAction::Today, now);
        assert_eq!(navigation.anchor(), now);
        navigate(
            &mut navigation,
            HistoryAction::Select(date(-86_400.0), CalendarScale::Day),
            now,
        );
        assert_eq!(navigation.scale(), CalendarScale::Day);
        assert_eq!(navigation.day_key(navigation.anchor()), "2026-03-09");
    }

    #[test]
    fn history_month_shows_days_and_the_selected_days_sessions() {
        let mut temp = TempStore::new();
        let store = &mut temp.store;
        book(store, "epub:a", "Quiet Hours");
        store
            .append_interval(&interval("A", "S1", -86_400.0, -86_400.0 + 900.0))
            .unwrap();
        let mut manual = interval("B", "S2", -86_400.0 + 7_200.0, -86_400.0 + 9_000.0);
        manual.mode = ReadingMode::Manual;
        store.append_interval(&manual).unwrap();
        let now = date(0.0);
        let mut navigation = CalendarNavigation::new("Europe/London", now, CalendarScale::Month);
        navigation.select(date(-86_400.0), Some(CalendarScale::Month));
        let view = history(store, &navigation, now, &HashMap::new()).unwrap();
        assert_eq!(view.days.len(), 31);
        assert_eq!(view.credited_seconds, 2_700.0);
        assert_eq!(view.active_days, 1);
        let detail = view.detail.unwrap();
        assert_eq!(detail.key, "2026-03-09");
        assert_eq!(detail.books.len(), 1);
        assert_eq!(detail.books[0].seconds, 2_700.0);
        assert_eq!(detail.sessions.len(), 2);
        assert_eq!(detail.sessions[0].modes, vec![ReadingMode::Automatic]);
        assert_eq!(detail.sessions[1].modes, vec![ReadingMode::Manual]);
        let tomorrow = view.days.iter().find(|d| d.key == "2026-03-11").unwrap();
        assert!(tomorrow.future);
    }

    #[test]
    fn ratings_and_reviews_are_the_macs_events() {
        let mut temp = TempStore::new();
        let store = &mut temp.store;
        book(store, "epub:a", "Quiet Hours");
        assert!(save_rating(store, "epub:a", Some(1.3), date(0.0)).is_err());
        assert!(save_rating(store, "epub:a", Some(5.25), date(0.0)).is_err());
        assert!(save_rating(store, "epub:missing", Some(1.0), date(0.0)).is_err());
        save_rating(store, "epub:a", Some(3.75), date(1.0)).unwrap();
        save_review(
            store,
            "epub:a",
            Some("  Stayed with me.\n".into()),
            date(2.0),
        )
        .unwrap();
        assert!(save_review(store, "epub:a", Some("x".repeat(50_001)), date(3.0)).is_err());
        let archive = store.archive().unwrap();
        let rated = archive
            .events
            .iter()
            .find(|e| e.kind == "bookRated")
            .unwrap();
        assert_eq!(rated.detail, "Rating chosen by the reader.");
        assert_eq!(rated.rating.as_ref().unwrap().value, Some(3.75));
        let shown = reviews(store, "UTC", &HashMap::new()).unwrap();
        assert_eq!(shown.books[0].review.as_deref(), Some("Stayed with me."));
        assert_eq!(shown.books[0].rating, Some(3.75));
        assert_eq!(shown.books[0].updated_at, Some(date(2.0)));

        // Whitespace clears, as an explicit `text: nil`; a cleared rating is gone, not older.
        save_review(store, "epub:a", Some(" \n ".into()), date(4.0)).unwrap();
        save_rating(store, "epub:a", None, date(5.0)).unwrap();
        let archive = store.archive().unwrap();
        let cleared = archive.events.last().unwrap();
        assert_eq!(cleared.detail, "Rating cleared by the reader.");
        let shown = reviews(store, "UTC", &HashMap::new()).unwrap();
        assert_eq!(shown.books[0].review, None);
        assert_eq!(shown.books[0].rating, None);
        assert_eq!(shown.books[0].updated_at, None);
    }

    #[test]
    fn mark_finished_once_on_the_canonical_book_and_timeline_groups_by_year() {
        let mut temp = TempStore::new();
        let store = &mut temp.store;
        book(store, "epub:a", "Quiet Hours");
        book(store, "epub:b", "Quiet Hours (second edition)");
        book(store, "epub:c", "Field Notes");
        store
            .merge(&BookMerge {
                id: "M".into(),
                source_id: "epub:b".into(),
                target_id: "epub:a".into(),
                active: true,
                date: date(-10.0),
            })
            .unwrap();
        let entry = mark_finished(store, "epub:b", date(0.0)).unwrap();
        assert_eq!(entry.id, "epub:a");
        assert_eq!(entry.source, "You");
        assert!(!entry.imported);
        assert_eq!(entry.finished_at, Some(date(0.0)));
        let again = mark_finished(store, "epub:a", date(100.0)).unwrap();
        assert_eq!(again.finished_at, Some(date(0.0)));
        let completions = store
            .archive()
            .unwrap()
            .events
            .iter()
            .filter(|e| e.kind == "bookCompleted")
            .count();
        assert_eq!(completions, 1);

        // An older finish from another year.
        let mut older = AuditEvent::new(date(1.0), "bookCompleted", "Imported.");
        older.book_id = Some("epub:c".into());
        older.completion = Some(BookCompletionEvidence {
            started_at: None,
            finished_at: Some(date(-86_400.0 * 365.0)),
            source: "Apple Books".into(),
            imported: true,
        });
        store.append_event(&older).unwrap();
        save_rating(store, "epub:a", Some(4.5), date(2.0)).unwrap();
        let shown = timeline(store, "Europe/London", &HashMap::new()).unwrap();
        let years: Vec<i64> = shown.years.iter().map(|y| y.year).collect();
        assert_eq!(years, vec![2026, 2025]);
        assert_eq!(shown.years[0].entries[0].rating, Some(4.5));
        assert_eq!(shown.years[1].entries[0].source, "Imported history");
        assert!(shown.undated.is_empty());

        // Merged editions are listed once, under the canonical record.
        let listed = reviews(store, "UTC", &HashMap::new()).unwrap();
        let ids: Vec<&str> = listed.books.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, vec!["epub:c", "epub:a"]);
        assert!(listed.books[1].finished.is_some());
    }
}
