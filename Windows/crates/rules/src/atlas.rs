//! Time evidence for History (`HistoryAtlas.swift`). Pages stay in [`crate::pages`].

use std::collections::HashMap;

use serde::Serialize;
use stillleaf_core::{
    AudiobookProgress, BookMerge, IntervalDisposition, ProgressObservation, ReadingInterval,
    SwiftDate,
};

use crate::calendar::{cmp_dates, max_date, min_date, DateInterval, ZoneCalendar};
use crate::merge::MergeResolver;
use crate::sessions::ReadingSessionGroup;
use crate::statistics::ReadingStatistics;

/// One interval clipped to a period, its credited duration shared by overlap.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasTimeSlice {
    pub interval: ReadingInterval,
    #[serde(rename = "bookID")]
    pub book_id: String,
    pub start: SwiftDate,
    pub end: SwiftDate,
    pub seconds: f64,
}

impl AtlasTimeSlice {
    pub fn id(&self) -> &str {
        &self.interval.id
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasBookTime {
    #[serde(rename = "bookID")]
    pub book_id: String,
    pub credited_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasDay {
    pub date: SwiftDate,
    pub key: String,
    pub books: Vec<AtlasBookTime>,
}

impl AtlasDay {
    pub fn credited_seconds(&self) -> f64 {
        self.books
            .iter()
            .fold(0.0, |total, book| total + book.credited_seconds)
    }
}

pub struct HistoryAtlas;

impl HistoryAtlas {
    /// Half-open clipping by elapsed seconds, including 23- and 25-hour civil days. Corrected
    /// duration is apportioned by overlap rather than replaced by wall time.
    pub fn slices(
        intervals: &[ReadingInterval],
        merges: &[BookMerge],
        period: DateInterval,
    ) -> Vec<AtlasTimeSlice> {
        let resolver = MergeResolver::new(merges);
        let period_end = period.end();
        let mut slices: Vec<AtlasTimeSlice> = intervals
            .iter()
            .filter_map(|interval| {
                let start = max_date(interval.start, period.start);
                let end = min_date(interval.end, period_end);
                let wall = interval.end.since(interval.start);
                if !(start < end
                    && wall > 0.0
                    && interval.duration.is_finite()
                    && interval.duration > 0.0)
                {
                    return None;
                }
                Some(AtlasTimeSlice {
                    interval: interval.clone(),
                    book_id: resolver.resolve(&interval.book_id),
                    start,
                    end,
                    seconds: interval.duration * end.since(start) / wall,
                })
            })
            .collect();
        slices.sort_by(|lhs, rhs| {
            if lhs.start == rhs.start {
                lhs.id().cmp(rhs.id())
            } else {
                cmp_dates(lhs.start, rhs.start)
            }
        });
        slices
    }

    /// Each overlapping interval split at calendar midnights. Excluded records remain inspectable
    /// through `slices` but never colour a chart or a ring.
    pub fn days(
        intervals: &[ReadingInterval],
        merges: &[BookMerge],
        period: DateInterval,
        timezone_id: &str,
    ) -> Vec<AtlasDay> {
        Self::days_from_slices(
            &Self::slices(intervals, merges, period),
            period,
            timezone_id,
        )
    }

    /// Reuses a period's clipping for summaries, charts and session details.
    pub fn days_from_slices(
        slices: &[AtlasTimeSlice],
        period: DateInterval,
        timezone_id: &str,
    ) -> Vec<AtlasDay> {
        let calendar = ZoneCalendar::display(timezone_id);
        let period_end = period.end();
        let mut dates: Vec<SwiftDate> = vec![];
        let mut ends: Vec<SwiftDate> = vec![];
        let mut cursor = calendar.start_of_day(period.start);
        while cursor < period_end {
            dates.push(cursor);
            let next = calendar.add_days(cursor, 1);
            if !(next > cursor) {
                ends.push(period_end);
                break;
            }
            ends.push(next);
            cursor = next;
        }
        let mut bins: Vec<HashMap<String, AtlasBookTime>> = vec![HashMap::new(); dates.len()];
        for slice in slices {
            if slice.interval.disposition == IntervalDisposition::Excluded {
                continue;
            }
            let mut start = slice.start;
            let low = dates.partition_point(|date| *date <= start);
            let Some(mut index) = low.checked_sub(1) else {
                continue;
            };
            while start < slice.end && index < dates.len() {
                let end = min_date(ends[index], slice.end);
                let seconds = slice.seconds * end.since(start) / slice.end.since(slice.start);
                let entry =
                    bins[index]
                        .entry(slice.book_id.clone())
                        .or_insert_with(|| AtlasBookTime {
                            book_id: slice.book_id.clone(),
                            credited_seconds: 0.0,
                        });
                if slice.interval.disposition == IntervalDisposition::Credited {
                    entry.credited_seconds += seconds;
                }
                start = end;
                index += 1;
            }
        }
        dates
            .iter()
            .zip(bins)
            .map(|(date, bin)| {
                let mut books: Vec<AtlasBookTime> = bin.into_values().collect();
                books.sort_by(|lhs, rhs| lhs.book_id.cmp(&rhs.book_id));
                AtlasDay {
                    date: *date,
                    key: ReadingStatistics::day_key(*date, timezone_id),
                    books,
                }
            })
            .collect()
    }

    /// The latest audiobook position recorded by the group's own edition and session within a
    /// half-open period. Never substitutes the latest position on a linked Library book.
    pub fn audio_position(
        group: &ReadingSessionGroup,
        observations: &[ProgressObservation],
        period: DateInterval,
    ) -> Option<AudiobookProgress> {
        let period_end = period.end();
        observations
            .iter()
            .enumerate()
            .filter(|(_, observation)| {
                observation
                    .audio
                    .as_ref()
                    .is_some_and(AudiobookProgress::is_valid)
                    && observation.observed_at >= period.start
                    && observation.observed_at < period_end
                    && group.intervals.iter().any(|interval| {
                        observation.book_id == interval.book_id
                            && observation.session_id.as_deref()
                                == Some(
                                    interval
                                        .audio_session_id
                                        .as_deref()
                                        .unwrap_or(&interval.session_id),
                                )
                            && observation.observed_at > interval.start
                            && observation.observed_at <= interval.end
                    })
            })
            .max_by(|(li, l), (ri, r)| {
                if l.observed_at == r.observed_at {
                    li.cmp(ri)
                } else {
                    cmp_dates(l.observed_at, r.observed_at)
                }
            })
            .and_then(|(_, observation)| observation.audio.clone())
    }
}
