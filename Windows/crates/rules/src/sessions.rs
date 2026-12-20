//! Presentation sessions (`ReadingSessionGrouping.swift`).

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;
use stillleaf_core::{
    AuditEvent, BookMerge, IntervalDisposition, ReadingInterval, ReadingMode, SwiftDate,
};

use crate::calendar::{cmp_dates, max_date};
use crate::merge::MergeResolver;
use crate::pages::{PageFilter, PageStatistics};

/// A presentation-only reading session. Its totals are sums of the recorded intervals; breaks
/// between intervals are never credited.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingSessionGroup {
    pub id: String,
    #[serde(rename = "bookID")]
    pub book_id: String,
    pub start: SwiftDate,
    pub end: SwiftDate,
    pub intervals: Vec<ReadingInterval>,
    pub credited_seconds: f64,
}

pub struct ReadingSessionGrouping;

impl ReadingSessionGrouping {
    /// The default `maximumBreak`: twenty minutes.
    pub const MAXIMUM_BREAK: f64 = 1_200.0;

    /// Groups checkpoint fragments and short automatic interruptions for display. Excluded
    /// intervals remain barriers, and callers preserve deliberate splits by naming the first
    /// interval after each split.
    pub fn groups(
        intervals: &[ReadingInterval],
        merges: &[BookMerge],
        maximum_break: f64,
        break_before_interval_ids: &HashSet<String>,
    ) -> Vec<ReadingSessionGroup> {
        let resolver = MergeResolver::new(merges);
        let limit = if maximum_break.is_finite() {
            maximum_break.max(0.0)
        } else {
            Self::MAXIMUM_BREAK
        };
        let mut order: Vec<usize> = (0..intervals.len()).collect();
        order.sort_by(|&lhs, &rhs| {
            let (l, r) = (&intervals[lhs], &intervals[rhs]);
            cmp_dates(l.start, r.start)
                .then(cmp_dates(l.end, r.end))
                .then_with(|| l.id.cmp(&r.id))
        });
        let mut result: Vec<ReadingSessionGroup> = vec![];
        let mut current: Option<ReadingSessionGroup> = None;
        for interval in order.into_iter().map(|index| &intervals[index]) {
            // An excluded interval is omitted from normal history but still separates visible
            // activity on either side of it.
            if interval.disposition == IntervalDisposition::Excluded {
                result.extend(current.take());
                continue;
            }
            let resolved_book_id = resolver.resolve(&interval.book_id);
            if let Some(group) = current.as_mut() {
                if !break_before_interval_ids.contains(&interval.id)
                    && can_append(interval, &resolved_book_id, group, limit)
                {
                    group.intervals.push(interval.clone());
                    group.end = max_date(group.end, interval.end);
                    if interval.disposition == IntervalDisposition::Credited {
                        group.credited_seconds += interval.duration;
                    }
                    continue;
                }
            }
            result.extend(current.take());
            current = Some(ReadingSessionGroup {
                id: interval.id.clone(),
                book_id: resolved_book_id,
                start: interval.start,
                end: interval.end,
                intervals: vec![interval.clone()],
                credited_seconds: interval.duration,
            });
        }
        result.extend(current);
        result
    }

    /// `groups(intervals:merges:)` with the default break and no explicit splits.
    pub fn default_groups(
        intervals: &[ReadingInterval],
        merges: &[BookMerge],
    ) -> Vec<ReadingSessionGroup> {
        Self::groups(intervals, merges, Self::MAXIMUM_BREAK, &HashSet::new())
    }

    /// Hides brief automatic noise after grouping; presentation only. Two minutes of recorded time
    /// keeps time-only reading; shorter automatic groups need novel page evidence. Pass the
    /// complete unfiltered group collection so display splits keep session-wide coverage.
    pub fn visible_groups(
        groups: &[ReadingSessionGroup],
        events: &[AuditEvent],
        merges: &[BookMerge],
        active_session_id: Option<&str>,
        corrected_interval_ids: &HashSet<String>,
    ) -> Vec<ReadingSessionGroup> {
        let resolver = MergeResolver::new(merges);
        let all_intervals: Vec<ReadingInterval> = groups
            .iter()
            .flat_map(|g| g.intervals.iter().cloned())
            .collect();
        let novel_events = PageStatistics::events_with_new_pages(events, &all_intervals, merges);
        let mut events_by_identity: HashMap<(String, String), Vec<AuditEvent>> = HashMap::new();
        for event in novel_events {
            let (Some(book_id), Some(session_id)) = (&event.book_id, &event.session_id) else {
                continue;
            };
            let key = (resolver.resolve(book_id), session_id.clone());
            events_by_identity.entry(key).or_default().push(event);
        }
        for bucket in events_by_identity.values_mut() {
            bucket.sort_by(|lhs, rhs| cmp_dates(lhs.date, rhs.date));
        }
        // Checkpoint evidence belongs to (start, end].
        let upper_bound =
            |events: &[AuditEvent], date: SwiftDate| events.partition_point(|e| e.date <= date);
        groups
            .iter()
            .filter(|group| {
                let always = group.intervals.iter().any(|i| {
                    i.mode != ReadingMode::Automatic
                        || Some(i.session_id.as_str()) == active_session_id
                        || corrected_interval_ids.contains(&i.id)
                });
                if always || group.credited_seconds >= 120.0 {
                    return true;
                }
                let sessions: BTreeSet<&str> = group
                    .intervals
                    .iter()
                    .map(|i| i.session_id.as_str())
                    .collect();
                let mut candidates: Vec<AuditEvent> = vec![];
                for session_id in sessions {
                    let key = (resolver.resolve(&group.book_id), session_id.to_owned());
                    let Some(bucket) = events_by_identity.get(&key) else {
                        continue;
                    };
                    let (low, high) = (
                        upper_bound(bucket, group.start),
                        upper_bound(bucket, group.end),
                    );
                    if low < high {
                        candidates.extend_from_slice(&bucket[low..high]);
                    }
                }
                PageStatistics::pages(
                    &candidates,
                    &group.intervals,
                    merges,
                    PageFilter::book(&group.book_id),
                ) > 0
            })
            .cloned()
            .collect()
    }
}

fn can_append(
    interval: &ReadingInterval,
    resolved_book_id: &str,
    group: &ReadingSessionGroup,
    maximum_break: f64,
) -> bool {
    let Some(previous) = group.intervals.last() else {
        return false;
    };
    if resolved_book_id != group.book_id || interval.mode != previous.mode {
        return false;
    }
    let gap = interval.start.since(previous.end);
    if !(gap >= 0.0) {
        return false;
    }
    match interval.mode {
        ReadingMode::Automatic => gap < maximum_break,
        ReadingMode::Manual | ReadingMode::Listening => interval.session_id == previous.session_id,
        ReadingMode::Imported => false,
    }
}
