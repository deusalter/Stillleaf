//! Page evidence: the page-turn tracker and page statistics (`PageTurns.swift`,
//! `AtlasPageTotals.swift`, `DailyPageTotal`).

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use stillleaf_core::store::validation::{
    is_control_character, valid_date, valid_page_adjustment, valid_page_turn,
};
use stillleaf_core::{
    AuditEvent, BookMerge, GoalChange, IntervalDisposition, PageTurnEvidence, ReadingInterval,
    ReadingMode, SwiftDate,
};

use crate::calendar::{cmp_dates, DateInterval, ZoneCalendar};
use crate::coverage::ReadingCoverage;
use crate::merge::MergeResolver;
use crate::statistics::{streak_of, StreakSummary};

/// A transient position from one verified reader layout. Page numbers in a reflowable book are
/// layout-specific and never treated as canonical.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReaderPagePosition {
    pub page: i64,
    /// A bounded navigation-capacity hint used only to cap burst inference.
    pub visible_pages: i64,
    pub layout_signature: String,
    pub total_pages: Option<i64>,
}

impl ReaderPagePosition {
    pub fn new(page: i64, visible_pages: i64, layout_signature: impl Into<String>) -> Self {
        ReaderPagePosition {
            page,
            visible_pages,
            layout_signature: layout_signature.into(),
            total_pages: None,
        }
    }

    pub fn with_total(mut self, total_pages: Option<i64>) -> Self {
        self.total_pages = total_pages;
        self
    }
}

#[derive(Clone, Debug)]
struct Baseline {
    book_id: String,
    session_id: String,
    position: ReaderPagePosition,
    date: SwiftDate,
    uptime: f64,
}

/// Counts bounded forward movement between two short-interval reader samples. Every rejected
/// sample becomes the next baseline, so jumps and gaps never backfill.
#[derive(Clone, Debug)]
pub struct PageTurnTracker {
    maximum_gap: f64,
    baseline: Option<Baseline>,
}

impl Default for PageTurnTracker {
    fn default() -> Self {
        Self::new(5.0)
    }
}

impl PageTurnTracker {
    pub const MAXIMUM_OBSERVED_PAGES: i64 = 8;
    pub const MINIMUM_SECONDS_PER_NAVIGATION: f64 = 0.25;

    pub fn new(maximum_gap: f64) -> Self {
        PageTurnTracker {
            maximum_gap: if maximum_gap.is_finite() {
                maximum_gap.clamp(0.0, 5.0)
            } else {
                5.0
            },
            baseline: None,
        }
    }

    pub fn maximum_gap(&self) -> f64 {
        self.maximum_gap
    }

    pub fn reset(&mut self) {
        self.baseline = None;
    }

    pub fn observe(
        &mut self,
        book_id: &str,
        session_id: &str,
        position: &ReaderPagePosition,
        date: SwiftDate,
        uptime: f64,
    ) -> Option<PageTurnEvidence> {
        if !(Self::valid_position(position)
            && !book_id.is_empty()
            && !session_id.is_empty()
            && valid_date(date)
            && uptime.is_finite()
            && uptime >= 0.0)
        {
            self.reset();
            return None;
        }
        let mut normalized = position.clone();
        if let Some(previous) = &self.baseline {
            if previous.book_id == book_id
                && previous.session_id == session_id
                && previous.position.layout_signature == position.layout_signature
                && uptime >= previous.uptime
                && uptime - previous.uptime <= self.maximum_gap
                && date >= previous.date
                && (date.since(previous.date) - (uptime - previous.uptime)).abs() <= 2.0
                && position.total_pages.is_none()
                && previous
                    .position
                    .total_pages
                    .is_none_or(|t| position.page <= t)
            {
                normalized.total_pages = previous.position.total_pages;
            }
        }
        let current = Baseline {
            book_id: book_id.to_owned(),
            session_id: session_id.to_owned(),
            position: normalized.clone(),
            date,
            uptime,
        };
        let previous = self.baseline.replace(current)?;
        if !(previous.book_id == book_id
            && previous.session_id == session_id
            && previous.position.layout_signature == position.layout_signature
            && previous.position.total_pages == normalized.total_pages
            && previous
                .position
                .total_pages
                .is_none_or(|t| position.total_pages.is_some() || position.page <= t))
        {
            return None;
        }
        let uptime_delta = uptime - previous.uptime;
        let wall_delta = date.since(previous.date);
        if !(uptime_delta >= 0.0
            && uptime_delta <= self.maximum_gap
            && wall_delta >= 0.0
            && (wall_delta - uptime_delta).abs() <= 2.0)
        {
            return None;
        }
        let delta = position.page - previous.position.page;
        let navigation_capacity =
            ((uptime_delta / Self::MINIMUM_SECONDS_PER_NAVIGATION).ceil() as i64).max(1);
        // A transient pane expansion is not proof that two physical pages were traversed. Only
        // capacity visible in both endpoint samples may widen a burst beyond the single-pane bound.
        let shared_pane_capacity = previous.position.visible_pages.min(position.visible_pages);
        let allowed = Self::MAXIMUM_OBSERVED_PAGES.min(navigation_capacity * shared_pane_capacity);
        if !(delta >= 1 && delta <= allowed) {
            return None;
        }
        Some(PageTurnEvidence {
            content: None,
            total_pages: normalized.total_pages,
            from_page: previous.position.page,
            to_page: position.page,
            pages_read: delta,
            visible_pages: position.visible_pages,
            layout_signature: position.layout_signature.clone(),
        })
    }

    pub fn valid_position(position: &ReaderPagePosition) -> bool {
        let signature = &position.layout_signature;
        position.page > 0
            && position.page <= 10_000_000
            && (1..=2).contains(&position.visible_pages)
            && position
                .total_pages
                .is_none_or(|t| t > 0 && t <= 10_000_000 && position.page <= t)
            && !signature.is_empty()
            && signature.chars().count() <= 128
            && !signature.chars().any(is_control_character)
    }

    /// `PageTurnTracker.valid(_ evidence:)`.
    pub fn valid_evidence(evidence: &PageTurnEvidence) -> bool {
        valid_page_turn(evidence)
    }
}

/// One civil day's qualified pages and the page goal in force that day.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyPageTotal {
    pub day: String,
    pub pages: i64,
    pub goal_pages: Option<f64>,
}

impl DailyPageTotal {
    pub fn qualifies(&self) -> bool {
        self.goal_pages
            .is_some_and(|goal| goal.is_finite() && goal > 0.0 && self.pages as f64 >= goal)
    }
}

/// Qualified pages for a visible History period.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasPageTotals {
    pub pages: i64,
    pub by_book: BTreeMap<String, i64>,
    pub by_day: BTreeMap<String, i64>,
    pub by_day_book: BTreeMap<String, BTreeMap<String, i64>>,
}

/// The optional filters Swift passes as defaulted arguments. Dates are half-open: `from` is
/// inclusive and `through` exclusive. `within` selects display intervals after coverage is resolved.
#[derive(Clone, Copy, Debug, Default)]
pub struct PageFilter<'a> {
    pub from: Option<SwiftDate>,
    pub through: Option<SwiftDate>,
    pub book_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub within: Option<&'a [ReadingInterval]>,
}

impl<'a> PageFilter<'a> {
    pub fn book(book_id: &'a str) -> Self {
        PageFilter {
            book_id: Some(book_id),
            ..Self::default()
        }
    }

    pub fn session(session_id: &'a str) -> Self {
        PageFilter {
            session_id: Some(session_id),
            ..Self::default()
        }
    }

    pub fn between(from: SwiftDate, through: SwiftDate) -> Self {
        PageFilter {
            from: Some(from),
            through: Some(through),
            ..Self::default()
        }
    }

    pub fn within(intervals: &'a [ReadingInterval]) -> Self {
        PageFilter {
            within: Some(intervals),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    date: SwiftDate,
    book_id: String,
    session_id: String,
    pages: i64,
    manual: bool,
}

/// `PageStatistics.Snapshot`: coverage prepared once for a complete effective history. Display
/// queries select already-qualified evidence, so earlier reading still prevents repeats.
#[derive(Clone, Debug)]
pub struct PageSnapshot {
    resolver: MergeResolver,
    entries: Vec<Entry>,
    by_book: HashMap<String, Vec<usize>>,
    by_session: HashMap<String, Vec<usize>>,
}

impl PageSnapshot {
    fn new(
        events: &[AuditEvent],
        effective_intervals: &[ReadingInterval],
        merges: &[BookMerge],
    ) -> Self {
        let resolver = MergeResolver::new(merges);
        let entries: Vec<Entry> = qualified(events, effective_intervals, merges, &Query::default())
            .into_iter()
            .filter_map(|item| {
                let event = &events[item.index];
                Some(Entry {
                    date: event.date,
                    book_id: resolver.resolve(event.book_id.as_deref()?),
                    session_id: event.session_id.clone()?,
                    pages: item.pages,
                    manual: event.page_adjustment.is_some(),
                })
            })
            .collect();
        let mut by_book: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_session: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            by_book
                .entry(entry.book_id.clone())
                .or_default()
                .push(index);
            by_session
                .entry(entry.session_id.clone())
                .or_default()
                .push(index);
        }
        PageSnapshot {
            resolver,
            entries,
            by_book,
            by_session,
        }
    }

    /// Daily totals from the same qualified coverage used by book and session queries.
    pub fn daily(
        &self,
        goals: &[GoalChange],
        timezone_id: &str,
        from: SwiftDate,
        through: SwiftDate,
    ) -> Vec<DailyPageTotal> {
        if !(through >= from) {
            return vec![];
        }
        let calendar = ZoneCalendar::reporting(timezone_id);
        let first = calendar.start_of_day(from);
        let last = calendar.start_of_day(through);
        let end_exclusive = calendar.add_days(last, 1);
        let mut latest_goal_by_day: HashMap<&str, &GoalChange> = HashMap::new();
        for goal in goals {
            latest_goal_by_day.insert(&goal.effective_day, goal);
        }
        let mut goal_days: Vec<&str> = latest_goal_by_day.keys().copied().collect();
        goal_days.sort_unstable();
        let mut active_goal: Option<f64> = None;
        let mut goal_index = 0;
        let mut output: Vec<DailyPageTotal> = vec![];
        let mut index_by_day: HashMap<String, usize> = HashMap::new();
        let mut day_start = first;
        while day_start <= last {
            let next_day = calendar.add_days(day_start, 1);
            let key = calendar.day_key(day_start);
            while goal_index < goal_days.len() && goal_days[goal_index] <= key.as_str() {
                active_goal = latest_goal_by_day
                    .get(goal_days[goal_index])
                    .and_then(|goal| goal.pages);
                goal_index += 1;
            }
            index_by_day.insert(key.clone(), output.len());
            output.push(DailyPageTotal {
                day: key,
                pages: 0,
                goal_pages: active_goal,
            });
            day_start = next_day;
        }
        for item in &self.entries {
            if item.date >= first && item.date < end_exclusive {
                if let Some(&index) = index_by_day.get(&calendar.day_key(item.date)) {
                    output[index].pages += item.pages;
                }
            }
        }
        output
    }

    /// Qualified pages matching `filter`; `manual_only` keeps explicit manual corrections.
    pub fn pages(&self, filter: PageFilter<'_>, manual_only: bool) -> i64 {
        if let (Some(from), Some(through)) = (filter.from, filter.through) {
            if through < from {
                return 0;
            }
        }
        let requested_book = filter.book_id.map(|id| self.resolver.resolve(id));
        let candidates: Vec<usize> = if let Some(book) = &requested_book {
            self.by_book.get(book).cloned().unwrap_or_default()
        } else if let Some(session) = filter.session_id {
            self.by_session.get(session).cloned().unwrap_or_default()
        } else {
            (0..self.entries.len()).collect()
        };
        let selected = filter
            .within
            .map(|intervals| PageIntervalIndex::new(intervals, &self.resolver));
        candidates
            .into_iter()
            .map(|index| &self.entries[index])
            .filter(|entry| {
                filter.session_id.is_none_or(|s| entry.session_id == s)
                    && (!manual_only || entry.manual)
                    && filter.from.is_none_or(|from| entry.date >= from)
                    && filter.through.is_none_or(|through| entry.date < through)
                    && selected
                        .as_ref()
                        .is_none_or(|s| s.contains(&entry.book_id, &entry.session_id, entry.date))
            })
            .map(|entry| entry.pages)
            .sum()
    }

    /// One pass over already-qualified evidence for a visible calendar period. Deduplication
    /// remains global; filtering never requalifies earlier pages.
    pub fn atlas_totals(&self, period: DateInterval, timezone_id: &str) -> AtlasPageTotals {
        let mut result = AtlasPageTotals::default();
        let calendar = ZoneCalendar::reporting(timezone_id);
        let period_end = period.end();
        let mut boundaries: Vec<(SwiftDate, String)> = vec![];
        let mut start = calendar.start_of_day(period.start);
        while start < period_end {
            let end = calendar.add_days(start, 1);
            if !(end > start) {
                break;
            }
            boundaries.push((end, calendar.day_key(start)));
            start = end;
        }
        if boundaries.is_empty() {
            return result;
        }
        // Entries are chronological: walk the civil boundaries once.
        let mut index = 0;
        for entry in &self.entries {
            if !(entry.date >= period.start && entry.date < period_end) {
                continue;
            }
            while index + 1 < boundaries.len() && entry.date >= boundaries[index].0 {
                index += 1;
            }
            let key = &boundaries[index].1;
            result.pages += entry.pages;
            *result.by_book.entry(entry.book_id.clone()).or_default() += entry.pages;
            *result.by_day.entry(key.clone()).or_default() += entry.pages;
            *result
                .by_day_book
                .entry(key.clone())
                .or_default()
                .entry(entry.book_id.clone())
                .or_default() += entry.pages;
        }
        result
    }
}

pub struct PageStatistics;

impl PageStatistics {
    pub fn snapshot(
        events: &[AuditEvent],
        effective_intervals: &[ReadingInterval],
        merges: &[BookMerge],
    ) -> PageSnapshot {
        PageSnapshot::new(events, effective_intervals, merges)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn daily(
        events: &[AuditEvent],
        effective_intervals: &[ReadingInterval],
        goals: &[GoalChange],
        merges: &[BookMerge],
        timezone_id: &str,
        from: SwiftDate,
        through: SwiftDate,
    ) -> Vec<DailyPageTotal> {
        Self::snapshot(events, effective_intervals, merges).daily(goals, timezone_id, from, through)
    }

    /// Observed pages and explicit manual corrections in a half-open date range. Evidence counts
    /// only when it belongs to a surviving, non-excluded effective interval.
    pub fn pages(
        events: &[AuditEvent],
        effective_intervals: &[ReadingInterval],
        merges: &[BookMerge],
        filter: PageFilter<'_>,
    ) -> i64 {
        if let (Some(from), Some(through)) = (filter.from, filter.through) {
            if through < from {
                return 0;
            }
        }
        qualified(
            events,
            effective_intervals,
            merges,
            &Query::from_filter(filter, true),
        )
        .iter()
        .map(|item| item.pages)
        .sum()
    }

    /// Manual corrections only. `within` is ignored, as Swift's signature has no such argument.
    pub fn manual_pages(
        events: &[AuditEvent],
        effective_intervals: &[ReadingInterval],
        merges: &[BookMerge],
        filter: PageFilter<'_>,
    ) -> i64 {
        let query = Query::from_filter(
            PageFilter {
                within: None,
                ..filter
            },
            true,
        );
        qualified(events, effective_intervals, merges, &query)
            .iter()
            .filter(|item| events[item.index].page_adjustment.is_some())
            .map(|item| item.pages)
            .sum()
    }

    /// Observed pages divided by confirmed foreground reading minutes. Both sides use only
    /// credited automatic intervals, so excluded time and manual entries cannot change the pace.
    /// `filter.from`/`through` are ignored, as Swift's signature has no such arguments.
    pub fn pages_per_minute(
        events: &[AuditEvent],
        effective_intervals: &[ReadingInterval],
        merges: &[BookMerge],
        filter: PageFilter<'_>,
    ) -> Option<f64> {
        let resolver = MergeResolver::new(merges);
        let requested_book = filter.book_id.map(|id| resolver.resolve(id));
        let credited: Vec<ReadingInterval> = effective_intervals
            .iter()
            .filter(|interval| {
                interval.mode == ReadingMode::Automatic
                    && interval.disposition == IntervalDisposition::Credited
                    && interval.duration.is_finite()
                    && interval.duration > 0.0
                    && filter.session_id.is_none_or(|s| interval.session_id == s)
                    && requested_book
                        .as_ref()
                        .is_none_or(|book| resolver.resolve(&interval.book_id) == *book)
            })
            .cloned()
            .collect();
        let selected_ids: Option<std::collections::HashSet<&str>> = filter
            .within
            .map(|intervals| intervals.iter().map(|i| i.id.as_str()).collect());
        let measured: Vec<ReadingInterval> = credited
            .iter()
            .filter(|i| {
                selected_ids
                    .as_ref()
                    .is_none_or(|ids| ids.contains(i.id.as_str()))
            })
            .cloned()
            .collect();
        let seconds: f64 = measured.iter().fold(0.0, |total, i| total + i.duration);
        if !(seconds > 0.0) {
            return None;
        }
        let query = Query {
            book_id: filter.book_id,
            session_id: filter.session_id,
            include_manual: false,
            selected: Some(&measured),
            ..Query::default()
        };
        let observed: i64 = qualified(events, &credited, merges, &query)
            .iter()
            .map(|item| item.pages)
            .sum();
        if observed <= 0 {
            return None;
        }
        Some(observed as f64 * 60.0 / seconds)
    }

    pub fn streak(days: &[DailyPageTotal], today: &str) -> StreakSummary {
        let mut ordered: Vec<(&str, bool)> = days
            .iter()
            .map(|d| (d.day.as_str(), d.qualifies()))
            .collect();
        ordered.sort_by(|lhs, rhs| lhs.0.cmp(rhs.0));
        streak_of(&ordered, today)
    }

    /// Events whose pages are novel across the whole history. Visibility callers resolve novelty
    /// before clipping to presentation groups.
    pub fn events_with_new_pages(
        events: &[AuditEvent],
        effective_intervals: &[ReadingInterval],
        merges: &[BookMerge],
    ) -> Vec<AuditEvent> {
        qualified(events, effective_intervals, merges, &Query::default())
            .into_iter()
            .filter(|item| item.pages > 0)
            .map(|item| events[item.index].clone())
            .collect()
    }
}

struct Qualified {
    index: usize,
    pages: i64,
}

struct Query<'a> {
    from: Option<SwiftDate>,
    through: Option<SwiftDate>,
    book_id: Option<&'a str>,
    session_id: Option<&'a str>,
    include_manual: bool,
    selected: Option<&'a [ReadingInterval]>,
}

impl Default for Query<'_> {
    fn default() -> Self {
        Query {
            from: None,
            through: None,
            book_id: None,
            session_id: None,
            include_manual: true,
            selected: None,
        }
    }
}

impl<'a> Query<'a> {
    fn from_filter(filter: PageFilter<'a>, include_manual: bool) -> Self {
        Query {
            from: filter.from,
            through: filter.through,
            book_id: filter.book_id,
            session_id: filter.session_id,
            include_manual,
            selected: filter.within,
        }
    }
}

/// Page events in date order (ties in recorded order) with their novel page counts.
fn qualified(
    events: &[AuditEvent],
    effective_intervals: &[ReadingInterval],
    merges: &[BookMerge],
    query: &Query<'_>,
) -> Vec<Qualified> {
    let resolver = MergeResolver::new(merges);
    let requested_book = query.book_id.map(|id| resolver.resolve(id));
    let intervals = PageIntervalIndex::new(effective_intervals, &resolver);
    let selected = query
        .selected
        .map(|intervals| PageIntervalIndex::new(intervals, &resolver));
    let mut coverage = ReadingCoverage::new();
    let mut order: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == "pageTurn" || e.kind == "manualPageAdjustment")
        .map(|(index, _)| index)
        .collect();
    order.sort_by(|&lhs, &rhs| cmp_dates(events[lhs].date, events[rhs].date).then(lhs.cmp(&rhs)));
    let mut output = vec![];
    for index in order {
        let event = &events[index];
        if event.completion.is_some() || event.rating.is_some() {
            continue;
        }
        let count = match (&event.page_turn, &event.page_adjustment) {
            (Some(evidence), None) if event.kind == "pageTurn" && valid_page_turn(evidence) => {
                evidence.pages_read
            }
            (None, Some(adjustment))
                if query.include_manual
                    && event.kind == "manualPageAdjustment"
                    && valid_page_adjustment(adjustment, event.date) =>
            {
                adjustment.pages
            }
            _ => continue,
        };
        let (Some(event_book), Some(event_session)) = (&event.book_id, &event.session_id) else {
            continue;
        };
        if query.session_id.is_some_and(|s| event_session != s) {
            continue;
        }
        let resolved_book = resolver.resolve(event_book);
        if requested_book
            .as_ref()
            .is_some_and(|book| *book != resolved_book)
        {
            continue;
        }
        // Event dates are recorded at checkpoint end boundaries; membership is start-exclusive.
        if !intervals.contains(&resolved_book, event_session, event.date) {
            continue;
        }
        // Resolve coverage before date filtering, so a range query cannot make an earlier
        // traversal disappear and credit the same content again.
        let novel = match &event.page_turn {
            Some(evidence) => coverage.pages(evidence, &resolved_book, event_session),
            None => count,
        };
        if query.from.is_some_and(|from| !(event.date >= from))
            || query.through.is_some_and(|through| !(event.date < through))
            || selected
                .as_ref()
                .is_some_and(|s| !s.contains(&resolved_book, event_session, event.date))
        {
            continue;
        }
        output.push(Qualified {
            index,
            pages: novel,
        });
    }
    output
}

/// Start-exclusive, end-inclusive interval membership, partitioned by book and session. Prefix
/// maximum ends also handle overlapping inputs.
#[derive(Clone, Debug, Default)]
struct PageIntervalIndex {
    groups: HashMap<(String, String), (Vec<SwiftDate>, Vec<SwiftDate>)>,
}

impl PageIntervalIndex {
    fn new(intervals: &[ReadingInterval], resolver: &MergeResolver) -> Self {
        let mut grouped: HashMap<(String, String), Vec<&ReadingInterval>> = HashMap::new();
        for interval in intervals {
            if interval.disposition == IntervalDisposition::Excluded {
                continue;
            }
            grouped
                .entry((
                    resolver.resolve(&interval.book_id),
                    interval.session_id.clone(),
                ))
                .or_default()
                .push(interval);
        }
        let groups = grouped
            .into_iter()
            .map(|(key, mut values)| {
                values.sort_by(|lhs, rhs| cmp_dates(lhs.start, rhs.start));
                let mut end = SwiftDate::distant_past();
                let maximum_ends = values
                    .iter()
                    .map(|interval| {
                        if interval.end > end {
                            end = interval.end;
                        }
                        end
                    })
                    .collect();
                (
                    key,
                    (values.iter().map(|i| i.start).collect(), maximum_ends),
                )
            })
            .collect();
        PageIntervalIndex { groups }
    }

    fn contains(&self, book_id: &str, session_id: &str, date: SwiftDate) -> bool {
        let Some((starts, maximum_ends)) = self
            .groups
            .get(&(book_id.to_owned(), session_id.to_owned()))
        else {
            return false;
        };
        let lower = starts.partition_point(|start| *start < date);
        lower > 0 && maximum_ends[lower - 1] >= date
    }
}
