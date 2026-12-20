//! Editing drafts for a book's reading dates (`ReadingCompletionDates.swift`).

use stillleaf_core::SwiftDate;

use crate::calendar::ZoneCalendar;

/// A local editing draft, never inferred from tracking sessions or the time an editor closes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReadingCompletionDates {
    pub started_at: Option<SwiftDate>,
    pub finished_at: Option<SwiftDate>,
}

impl ReadingCompletionDates {
    pub fn new(started_at: Option<SwiftDate>, finished_at: Option<SwiftDate>) -> Self {
        ReadingCompletionDates {
            started_at,
            finished_at,
        }
    }

    /// 1900-01-01T00:00:00Z.
    pub fn earliest_date() -> SwiftDate {
        SwiftDate::from_unix(-2_208_988_800.0)
    }

    /// 2200-01-01T00:00:00Z.
    pub fn latest_date() -> SwiftDate {
        SwiftDate::from_unix(7_258_118_400.0)
    }

    pub fn validation_message(&self, now: SwiftDate) -> Option<&'static str> {
        for date in [self.started_at, self.finished_at].into_iter().flatten() {
            if !(date.unix().is_finite()
                && date >= Self::earliest_date()
                && date <= Self::latest_date())
            {
                return Some("Choose a date between 1900 and 2200.");
            }
            if date > now {
                return Some("Reading dates cannot be in the future.");
            }
        }
        if let (Some(start), Some(finish)) = (self.started_at, self.finished_at) {
            if start > finish {
                return Some("The start date must be on or before the finish date.");
            }
        }
        None
    }

    /// Selecting a different civil day keeps the recorded wall-clock time, using calendar
    /// arithmetic across DST. Selecting the same day preserves the exact instant.
    pub fn selecting(
        day: SwiftDate,
        original: Option<SwiftDate>,
        calendar: &ZoneCalendar,
        now: SwiftDate,
    ) -> SwiftDate {
        if let Some(original) = original {
            if calendar.is_same_day(day, original) {
                return original;
            }
        }
        let clock = calendar.components(original.unwrap_or_else(|| calendar.start_of_day(day)));
        let result = calendar.set_time(
            day,
            clock.hour as i64,
            clock.minute as i64,
            clock.second as i64,
        );
        if now < result {
            now
        } else {
            result
        }
    }
}
