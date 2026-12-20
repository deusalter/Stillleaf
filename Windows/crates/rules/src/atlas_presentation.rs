//! Prepared History periods and their cache (`HistoryAtlasPresentation.swift`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde::Serialize;
use stillleaf_core::{
    new_id, AudiobookProgress, AuditEvent, BookMerge, BookRecord, IntervalDisposition,
    ProgressObservation, ReadingInterval, ReadingMode, SwiftDate,
};

use crate::atlas::{AtlasDay, AtlasTimeSlice, HistoryAtlas};
use crate::calendar::{cmp_dates, DateInterval, ZoneCalendar};
use crate::history::FinishedBookEntry;
use crate::merge::MergeResolver;
use crate::navigation::{CalendarNavigation, CalendarScale};
use crate::pages::{PageFilter, PageSnapshot};
use crate::sessions::{ReadingSessionGroup, ReadingSessionGrouping};
use crate::text::{localized_standard_compare, ordered_by_key};

const UNKNOWN_BOOK: &str = "Unknown book";

/// A committed archive revision, shared by value with period requests.
#[derive(Clone, Debug)]
pub struct HistoryAtlasSource {
    pub revision: String,
    pub books_by_id: HashMap<String, BookRecord>,
    pub intervals: Vec<ReadingInterval>,
    pub display_intervals: Vec<ReadingInterval>,
    pub sessions: Vec<ReadingSessionGroup>,
    pub events: Vec<AuditEvent>,
    pub progress: Vec<ProgressObservation>,
    pub merges: Vec<BookMerge>,
    pub finished_books: Vec<FinishedBookEntry>,
    pub page_evidence: PageSnapshot,
}

impl HistoryAtlasSource {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        books: &[BookRecord],
        intervals: Vec<ReadingInterval>,
        events: Vec<AuditEvent>,
        progress: Vec<ProgressObservation>,
        merges: Vec<BookMerge>,
        finished_books: Vec<FinishedBookEntry>,
        page_evidence: PageSnapshot,
        break_before_interval_ids: &HashSet<String>,
    ) -> Self {
        let books_by_id = books.iter().map(|b| (b.id.clone(), b.clone())).collect();
        let sessions = ReadingSessionGrouping::groups(
            &intervals,
            &merges,
            ReadingSessionGrouping::MAXIMUM_BREAK,
            break_before_interval_ids,
        );
        let mut displayed: Vec<ReadingInterval> = vec![];
        for interval in ordered_by_key(&intervals, |i| i.start, false) {
            if let Some(previous) = displayed.last_mut() {
                if previous.session_id == interval.session_id
                    && previous.book_id == interval.book_id
                    && previous.mode == interval.mode
                    && previous.disposition == interval.disposition
                    && previous.end.since(interval.start).abs() < 0.001
                {
                    if !previous.id.starts_with("group:") {
                        previous.id = format!("group:{}", previous.id);
                    }
                    previous.end = interval.end;
                    previous.duration += interval.duration;
                    continue;
                }
            }
            displayed.push(interval);
        }
        HistoryAtlasSource {
            revision: new_id(),
            books_by_id,
            display_intervals: ordered_by_key(&displayed, |i| i.start, true),
            intervals,
            sessions,
            events,
            progress,
            merges,
            finished_books,
            page_evidence,
        }
    }

    fn title(&self, id: &str) -> &str {
        self.books_by_id
            .get(id)
            .map_or(UNKNOWN_BOOK, |b| b.title.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryAtlasKey {
    pub revision: String,
    #[serde(rename = "timezoneID")]
    pub timezone_id: String,
    pub scale: CalendarScale,
    pub period: DateInterval,
    pub today: String,
    #[serde(rename = "localeID")]
    pub locale_id: String,
}

impl Eq for HistoryAtlasKey {}

impl Hash for HistoryAtlasKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.revision.hash(state);
        self.timezone_id.hash(state);
        self.scale.hash(state);
        self.period.start.reference().to_bits().hash(state);
        self.period.duration.to_bits().hash(state);
        self.today.hash(state);
        self.locale_id.hash(state);
    }
}

impl HistoryAtlasKey {
    pub fn new(
        source: &HistoryAtlasSource,
        navigation: &CalendarNavigation,
        now: SwiftDate,
        locale_id: &str,
    ) -> Self {
        HistoryAtlasKey {
            revision: source.revision.clone(),
            timezone_id: navigation.timezone_id().to_owned(),
            scale: navigation.scale(),
            period: navigation.period(),
            today: navigation.day_key(now),
            locale_id: locale_id.to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasSessionPresentation {
    pub session: ReadingSessionGroup,
    pub slices: Vec<AtlasTimeSlice>,
    pub credited_seconds: f64,
    pub pages: i64,
    pub manual_pages: i64,
    pub listening: bool,
    pub position: Option<AudiobookProgress>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasDayPresentation {
    pub day: AtlasDay,
    pub pages: i64,
    pub pages_by_book: BTreeMap<String, i64>,
    pub positions_by_book: BTreeMap<String, AudiobookProgress>,
    #[serde(rename = "bookIDs")]
    pub book_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct AtlasYearMark {
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasYearRow {
    pub id: String,
    pub credited_seconds: f64,
    pub pages: i64,
    pub activity: Vec<AtlasYearMark>,
    pub finishes: Vec<f64>,
    pub target: SwiftDate,
    /// Exact local dates for keyboard chart navigation, newest first.
    pub recorded_dates: Vec<SwiftDate>,
}

/// All archive-dependent chart work for one visible period.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryAtlasPeriod {
    pub key: HistoryAtlasKey,
    pub days: Vec<AtlasDay>,
    pub days_by_key: BTreeMap<String, AtlasDayPresentation>,
    pub pages: i64,
    pub credited_seconds: f64,
    pub active_days: i64,
    pub seconds_by_book: BTreeMap<String, f64>,
    pub pages_by_book: BTreeMap<String, i64>,
    #[serde(rename = "creditedBookIDs")]
    pub credited_book_ids: Vec<String>,
    pub slices: Vec<AtlasTimeSlice>,
    pub display_slices_by_book: BTreeMap<String, Vec<AtlasTimeSlice>>,
    pub display_start: Option<SwiftDate>,
    #[serde(rename = "dayBookIDs")]
    pub day_book_ids: Vec<String>,
    pub sessions: Vec<AtlasSessionPresentation>,
    pub year_rows: Vec<AtlasYearRow>,
    pub month_positions: Vec<f64>,
}

impl HistoryAtlasPeriod {
    pub fn new(
        source: &HistoryAtlasSource,
        navigation: &CalendarNavigation,
        now: SwiftDate,
        locale_id: &str,
    ) -> Self {
        let key = HistoryAtlasKey::new(source, navigation, now, locale_id);
        let period = key.period;
        let period_end = period.end();
        let calendar = navigation.calendar();
        let resolver = MergeResolver::new(&source.merges);
        let slices = HistoryAtlas::slices(&source.intervals, &source.merges, period);
        let days = HistoryAtlas::days_from_slices(&slices, period, &key.timezone_id);
        let totals = source.page_evidence.atlas_totals(period, &key.timezone_id);
        let credited_seconds = days
            .iter()
            .fold(0.0, |total, day| total + day.credited_seconds());
        let active_days = days
            .iter()
            .filter(|day| {
                day.credited_seconds() > 0.0
                    || totals.by_day.get(&day.key).copied().unwrap_or(0) > 0
            })
            .count() as i64;
        let mut seconds: BTreeMap<String, f64> = BTreeMap::new();
        for day in &days {
            for book in &day.books {
                *seconds.entry(book.book_id.clone()).or_default() += book.credited_seconds;
            }
        }
        let page_book_ids: Vec<String> = totals
            .by_book
            .iter()
            .filter(|(_, pages)| **pages > 0)
            .map(|(id, _)| id.clone())
            .collect();
        let credited_book_ids = sorted_unique(
            seconds
                .iter()
                .filter(|(_, s)| **s > 0.0)
                .map(|(id, _)| id.clone())
                .chain(page_book_ids.iter().cloned()),
        );

        // Resolve observation identities only for indexing; audio_position checks originals.
        let needs_sessions = matches!(
            navigation.scale(),
            CalendarScale::Day | CalendarScale::Month
        );
        let mut observations_by_book: HashMap<String, Vec<ProgressObservation>> = HashMap::new();
        let mut overlapping_sessions: Vec<ReadingSessionGroup> = vec![];
        let mut intervals_by_book: HashMap<String, Vec<ReadingInterval>> = HashMap::new();
        if needs_sessions {
            for observation in &source.progress {
                if observation.observed_at >= period.start && observation.observed_at < period_end {
                    observations_by_book
                        .entry(resolver.resolve(&observation.book_id))
                        .or_default()
                        .push(observation.clone());
                }
            }
            overlapping_sessions = source
                .sessions
                .iter()
                .filter(|s| s.end > period.start && s.start < period_end)
                .cloned()
                .collect();
            for interval in overlapping_sessions.iter().flat_map(|s| s.intervals.iter()) {
                intervals_by_book
                    .entry(resolver.resolve(&interval.book_id))
                    .or_default()
                    .push(interval.clone());
            }
        }
        let canonical_book_ids: HashSet<String> = source
            .books_by_id
            .keys()
            .map(|id| resolver.resolve(id))
            .collect();
        let mut days_by_key = BTreeMap::new();
        for day in &days {
            let end = calendar.add_days(day.date, 1);
            let day_period = DateInterval::new(day.date, end);
            let book_pages = totals
                .by_day_book
                .get(&day.key)
                .cloned()
                .unwrap_or_default();
            let ids = sorted_unique(
                day.books.iter().map(|b| b.book_id.clone()).chain(
                    book_pages
                        .iter()
                        .filter(|(id, pages)| **pages > 0 && canonical_book_ids.contains(*id))
                        .map(|(id, _)| id.clone()),
                ),
            );
            let mut positions = BTreeMap::new();
            if navigation.scale() == CalendarScale::Month {
                for id in &ids {
                    let group = ReadingSessionGroup {
                        id: id.clone(),
                        book_id: id.clone(),
                        start: day.date,
                        end,
                        intervals: intervals_by_book.get(id).cloned().unwrap_or_default(),
                        credited_seconds: 0.0,
                    };
                    let observations = observations_by_book.get(id).map_or(&[][..], Vec::as_slice);
                    if let Some(position) =
                        HistoryAtlas::audio_position(&group, observations, day_period)
                    {
                        positions.insert(id.clone(), position);
                    }
                }
            }
            days_by_key.insert(
                day.key.clone(),
                AtlasDayPresentation {
                    day: day.clone(),
                    pages: totals.by_day.get(&day.key).copied().unwrap_or(0),
                    pages_by_book: book_pages,
                    positions_by_book: positions,
                    book_ids: ids,
                },
            );
        }

        let mut display_slices_by_book: BTreeMap<String, Vec<AtlasTimeSlice>> = BTreeMap::new();
        let mut display_start = None;
        let mut day_book_ids = vec![];
        let mut sessions = vec![];
        if navigation.scale() == CalendarScale::Day {
            let display_slices =
                HistoryAtlas::slices(&source.display_intervals, &source.merges, period);
            display_start = display_slices
                .iter()
                .map(|s| s.start)
                .min_by(|l, r| cmp_dates(*l, *r));
            for slice in display_slices {
                if slice.interval.disposition != IntervalDisposition::Excluded {
                    display_slices_by_book
                        .entry(slice.book_id.clone())
                        .or_default()
                        .push(slice);
                }
            }
            day_book_ids = sorted_unique(
                slices
                    .iter()
                    .filter(|s| s.interval.disposition != IntervalDisposition::Excluded)
                    .map(|s| s.book_id.clone())
                    .chain(page_book_ids.iter().cloned()),
            );
            day_book_ids
                .sort_by(|l, r| localized_standard_compare(source.title(l), source.title(r)));
            let mut slices_by_interval: HashMap<&str, &AtlasTimeSlice> = HashMap::new();
            for slice in &slices {
                slices_by_interval.entry(slice.id()).or_insert(slice);
            }
            let audio_identities: HashSet<(&str, Option<&str>)> = source
                .progress
                .iter()
                .filter(|p| p.audio.is_some())
                .map(|p| (p.book_id.as_str(), p.session_id.as_deref()))
                .collect();
            let mut ordered = overlapping_sessions.clone();
            ordered.sort_by(|l, r| cmp_dates(l.start, r.start));
            sessions = ordered
                .into_iter()
                .map(|group| {
                    let parts: Vec<AtlasTimeSlice> = group
                        .intervals
                        .iter()
                        .filter_map(|i| slices_by_interval.get(i.id.as_str()).map(|s| (*s).clone()))
                        .collect();
                    let credited = parts
                        .iter()
                        .filter(|s| s.interval.disposition == IntervalDisposition::Credited)
                        .fold(0.0, |total, s| total + s.seconds);
                    let filter = PageFilter {
                        from: Some(period.start),
                        through: Some(period_end),
                        book_id: Some(&group.book_id),
                        session_id: None,
                        within: Some(&group.intervals),
                    };
                    let pages = source.page_evidence.pages(filter, false);
                    let manual_pages = source.page_evidence.pages(filter, true);
                    let listening = group.intervals.iter().any(|i| {
                        i.mode == ReadingMode::Listening
                            || i.audio_session_id.is_some()
                            || audio_identities
                                .contains(&(i.book_id.as_str(), Some(i.session_id.as_str())))
                    });
                    let observations = observations_by_book
                        .get(&group.book_id)
                        .map_or(&[][..], Vec::as_slice);
                    let position = HistoryAtlas::audio_position(&group, observations, period);
                    AtlasSessionPresentation {
                        session: group,
                        slices: parts,
                        credited_seconds: credited,
                        pages,
                        manual_pages,
                        listening,
                        position,
                    }
                })
                .collect();
        }

        let fraction = |date: SwiftDate| date.since(period.start) / period.duration.max(1.0);
        let month_positions = if navigation.scale() == CalendarScale::Year {
            navigation.year_months().into_iter().map(fraction).collect()
        } else {
            vec![]
        };
        let year_rows = if navigation.scale() == CalendarScale::Year {
            year_rows(
                source,
                calendar,
                &resolver,
                &days,
                &totals.by_day_book,
                &totals.by_book,
                &seconds,
                period,
                now,
            )
        } else {
            vec![]
        };

        HistoryAtlasPeriod {
            key,
            days,
            days_by_key,
            pages: totals.pages,
            credited_seconds,
            active_days,
            seconds_by_book: seconds,
            pages_by_book: totals.by_book,
            credited_book_ids,
            slices,
            display_slices_by_book,
            display_start,
            day_book_ids,
            sessions,
            year_rows,
            month_positions,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn year_rows(
    source: &HistoryAtlasSource,
    calendar: &ZoneCalendar,
    resolver: &MergeResolver,
    days: &[AtlasDay],
    by_day_book: &BTreeMap<String, BTreeMap<String, i64>>,
    by_book: &BTreeMap<String, i64>,
    seconds: &BTreeMap<String, f64>,
    period: DateInterval,
    now: SwiftDate,
) -> Vec<AtlasYearRow> {
    let period_end = period.end();
    let fraction = |date: SwiftDate| date.since(period.start) / period.duration.max(1.0);
    // One cutoff for every book and date.
    let today = calendar.start_of_day(now);
    let mut activity: HashMap<String, Vec<AtlasYearMark>> = HashMap::new();
    let mut recorded: HashMap<String, Vec<SwiftDate>> = HashMap::new();
    let mut first_dates: HashMap<String, SwiftDate> = HashMap::new();
    let mut last_active: HashMap<String, SwiftDate> = HashMap::new();
    let note_first = |first_dates: &mut HashMap<String, SwiftDate>, id: &str, date: SwiftDate| {
        let entry = first_dates
            .entry(id.to_owned())
            .or_insert(SwiftDate::distant_future());
        if date < *entry {
            *entry = date;
        }
    };
    for day in days {
        let end = calendar.add_days(day.date, 1);
        let mark = AtlasYearMark {
            start: fraction(day.date),
            end: fraction(end),
        };
        for book in &day.books {
            recorded
                .entry(book.book_id.clone())
                .or_default()
                .push(day.date);
            note_first(&mut first_dates, &book.book_id, day.date);
            if book.credited_seconds > 0.0 {
                activity.entry(book.book_id.clone()).or_default().push(mark);
                last_active.insert(book.book_id.clone(), day.date);
            }
        }
        // Qualified page evidence can exist without recorded time: keep its book and day visible
        // without manufacturing seconds.
        for (id, pages) in by_day_book.get(&day.key).into_iter().flatten() {
            if *pages <= 0 {
                continue;
            }
            recorded.entry(id.clone()).or_default().push(day.date);
            note_first(&mut first_dates, id, day.date);
            last_active.insert(id.clone(), day.date);
            if !day
                .books
                .iter()
                .any(|b| b.book_id == *id && b.credited_seconds > 0.0)
            {
                activity.entry(id.clone()).or_default().push(mark);
            }
        }
    }
    let mut finishes: HashMap<String, Vec<SwiftDate>> = HashMap::new();
    for entry in &source.finished_books {
        let Some(date) = entry.finished_at else {
            continue;
        };
        if !(date >= period.start && date < period_end && date <= now) {
            continue;
        }
        let id = resolver.resolve(&entry.id);
        recorded
            .entry(id.clone())
            .or_default()
            .push(calendar.start_of_day(date));
        note_first(&mut first_dates, &id, date);
        finishes.entry(id).or_default().push(date);
    }
    let mut ids: Vec<&String> = first_dates.keys().collect();
    ids.sort_by(|l, r| {
        let (a, b) = (first_dates[*l], first_dates[*r]);
        if a != b {
            return cmp_dates(a, b);
        }
        localized_standard_compare(source.title(l), source.title(r)).then_with(|| l.cmp(r))
    });
    ids.into_iter()
        .map(|id| {
            let mut dates: Vec<SwiftDate> = recorded
                .get(id)
                .map(|d| d.iter().copied().filter(|date| *date <= today).collect())
                .unwrap_or_default();
            dates.sort_by(|l, r| cmp_dates(*r, *l));
            dates.dedup();
            let book_finishes = finishes.get(id).cloned().unwrap_or_default();
            let target = last_active
                .get(id)
                .copied()
                .or_else(|| {
                    book_finishes
                        .first()
                        .map(|date| calendar.start_of_day(*date))
                })
                .unwrap_or(period.start);
            AtlasYearRow {
                id: id.clone(),
                credited_seconds: seconds.get(id).copied().unwrap_or(0.0),
                pages: by_book.get(id).copied().unwrap_or(0),
                activity: activity.get(id).cloned().unwrap_or_default(),
                finishes: book_finishes.iter().map(|d| fraction(*d)).collect(),
                target,
                recorded_dates: dates,
            }
        })
        .collect()
}

fn sorted_unique(ids: impl Iterator<Item = String>) -> Vec<String> {
    let mut ids: Vec<String> = ids.collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The request was cancelled before its period was ready; nothing was cached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the History request was cancelled")]
pub struct Cancelled;

/// Keeps the most recent `capacity` periods of one archive revision. A cancelled request never
/// populates the cache. Swift's actor isolation becomes `&mut self`; share it behind a lock.
#[derive(Debug)]
pub struct HistoryAtlasCache {
    entries: HashMap<HistoryAtlasKey, Arc<HistoryAtlasPeriod>>,
    order: Vec<HistoryAtlasKey>,
    revision: Option<String>,
    capacity: usize,
}

impl Default for HistoryAtlasCache {
    fn default() -> Self {
        Self::new(8)
    }
}

impl HistoryAtlasCache {
    pub fn new(capacity: usize) -> Self {
        HistoryAtlasCache {
            entries: HashMap::new(),
            order: vec![],
            revision: None,
            capacity: capacity.max(1),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// The prepared period, from the cache when possible. `is_cancelled` is checked before and
    /// after the work, as Swift's `Task.checkCancellation()` is.
    pub fn presentation(
        &mut self,
        source: &HistoryAtlasSource,
        navigation: &CalendarNavigation,
        now: SwiftDate,
        locale_id: &str,
        is_cancelled: impl Fn() -> bool,
    ) -> Result<Arc<HistoryAtlasPeriod>, Cancelled> {
        if is_cancelled() {
            return Err(Cancelled);
        }
        let key = HistoryAtlasKey::new(source, navigation, now, locale_id);
        if self.revision.as_deref() != Some(source.revision.as_str()) {
            self.entries.clear();
            self.order.clear();
            self.revision = Some(source.revision.clone());
        }
        if let Some(cached) = self.entries.get(&key).cloned() {
            self.order.retain(|k| *k != key);
            self.order.push(key);
            return Ok(cached);
        }
        let prepared = Arc::new(HistoryAtlasPeriod::new(source, navigation, now, locale_id));
        if is_cancelled() {
            return Err(Cancelled);
        }
        self.entries.insert(key.clone(), prepared.clone());
        self.order.push(key);
        while self.order.len() > self.capacity {
            let oldest = self.order.remove(0);
            self.entries.remove(&oldest);
        }
        Ok(prepared)
    }
}

/// A request token that also rejects ABA navigation (day → year → the same day).
#[derive(Clone, Copy, Debug, Default)]
pub struct HistoryAtlasRequestGate {
    generation: u64,
}

impl HistoryAtlasRequestGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub fn accepts(&self, token: u64) -> bool {
        token == self.generation
    }
}
