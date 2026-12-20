//! Daily and annual goals (`ReadingGoals.swift`, `DailyGoalProgress`).

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use serde::Serialize;
use stillleaf_core::{AuditEvent, BookMerge, BookRecord, DailyGoalUnit, GoalChange, SwiftDate};

use crate::calendar::{cmp_dates, ZoneCalendar};
use crate::history::BookHistory;
use crate::merge::MergeResolver;

/// The goal values Settings, onboarding and the model accept. Stored history is validated more
/// leniently so older archives keep loading.
pub struct ReadingGoalLimits;

impl ReadingGoalLimits {
    pub const DAILY_PAGES: RangeInclusive<i64> = 1..=10_000;
    pub const DAILY_MINUTES: RangeInclusive<i64> = 1..=1_440;
    pub const ANNUAL_BOOKS: RangeInclusive<i64> = 1..=10_000;
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyGoalProgress {
    pub unit: DailyGoalUnit,
    pub value: f64,
    pub target: Option<f64>,
    pub fraction: f64,
    pub reached: bool,
}

pub struct ReadingGoals;

impl ReadingGoals {
    /// Progress for `day` against the goal in force then; the same day's later goal wins.
    pub fn daily(
        day: &str,
        pages: i64,
        credited_seconds: f64,
        goals: &[GoalChange],
    ) -> DailyGoalProgress {
        let active = goals
            .iter()
            .enumerate()
            .filter(|(_, goal)| goal.effective_day.as_str() <= day)
            .max_by(|lhs, rhs| {
                lhs.1
                    .effective_day
                    .cmp(&rhs.1.effective_day)
                    .then(lhs.0.cmp(&rhs.0))
            })
            .map(|(_, goal)| goal);
        let unit = active.map_or(DailyGoalUnit::Minutes, GoalChange::resolved_unit);
        let value = match unit {
            DailyGoalUnit::Pages => pages.max(0) as f64,
            DailyGoalUnit::Minutes => credited_seconds.max(0.0) / 60.0,
        };
        let target = match unit {
            DailyGoalUnit::Pages => active.and_then(|goal| goal.pages),
            DailyGoalUnit::Minutes => Some(active.map_or(20.0, |goal| goal.minutes)),
        };
        let valid_target = target.filter(|t| t.is_finite() && *t > 0.0);
        DailyGoalProgress {
            unit,
            value,
            target: valid_target,
            fraction: valid_target.map_or(0.0, |t| (value / t).min(1.0)),
            reached: valid_target.is_some_and(|t| value >= t),
        }
    }

    /// The latest annual goal for `year`; `None` when unset or explicitly disabled.
    pub fn annual_target(year: i64, events: &[AuditEvent]) -> Option<i64> {
        events
            .iter()
            .filter(|e| {
                e.kind == "annualGoalChanged"
                    && e.annual_goal.as_ref().is_some_and(|g| g.year == year)
            })
            .max_by(|lhs, rhs| {
                if lhs.date == rhs.date {
                    lhs.id.cmp(&rhs.id)
                } else {
                    cmp_dates(lhs.date, rhs.date)
                }
            })
            .and_then(|e| e.annual_goal.as_ref().and_then(|g| g.books))
    }

    /// Distinct canonical books finished in `year` (in `timezone_id`), no later than `now`.
    pub fn finished_count(
        year: i64,
        timezone_id: &str,
        books: &[BookRecord],
        events: &[AuditEvent],
        merges: &[BookMerge],
        now: SwiftDate,
    ) -> i64 {
        if !(1..=9999).contains(&year) {
            return 0;
        }
        let calendar = ZoneCalendar::reporting(timezone_id);
        let resolver = MergeResolver::new(merges);
        let canonical_books = canonicalized_books(books, &resolver);
        let canonical_events: Vec<AuditEvent> = events
            .iter()
            .map(|event| {
                let mut result = event.clone();
                if event.kind == "bookCompleted" {
                    if let Some(book_id) = &event.book_id {
                        result.book_id = Some(resolver.resolve(book_id));
                    }
                }
                result
            })
            .collect();
        let ids: HashSet<String> =
            BookHistory::completed_books(&canonical_books, &canonical_events)
                .into_iter()
                .filter(|entry| {
                    entry
                        .finished_at
                        .is_some_and(|f| f <= now && calendar.components(f).year == year)
                })
                .map(|entry| entry.id)
                .collect();
        ids.len() as i64
    }
}

/// Keeps the first archive position for a merged identity while preferring the canonical
/// target's own metadata when that record is available.
fn canonicalized_books(books: &[BookRecord], resolver: &MergeResolver) -> Vec<BookRecord> {
    let mut order: Vec<String> = vec![];
    let mut records: HashMap<String, BookRecord> = HashMap::new();
    for book in books {
        let canonical_id = resolver.resolve(&book.id);
        let mut canonical_book = book.clone();
        canonical_book.id = canonical_id.clone();
        let known = records.contains_key(&canonical_id);
        if !known {
            order.push(canonical_id.clone());
        }
        if !known || book.id == canonical_id {
            records.insert(canonical_id, canonical_book);
        }
    }
    order
        .into_iter()
        .filter_map(|id| records.remove(&id))
        .collect()
}
