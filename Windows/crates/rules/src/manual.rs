//! Manual "Add reading time" entries and their text parsers (`ManualReadingEntry.swift`,
//! `ManualEntryParsing.swift`).

use stillleaf_core::{
    new_id, AuditEvent, IntervalDisposition, ManualEntryRecords, ManualPageAdjustmentEvidence,
    ProgressObservation, ReadingInterval, ReadingMode, SwiftDate,
};

use crate::goals::ReadingGoalLimits;

/// Pages the user says they read, as a count or as a position range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualPages {
    Count(i64),
    /// Where the user started and stopped, as bookmark positions: `to - from` pages were turned.
    Range {
        from: i64,
        to: i64,
    },
}

impl ManualPages {
    pub fn count(&self) -> i64 {
        match *self {
            ManualPages::Count(count) => count,
            ManualPages::Range { from, to } => to - from,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ManualEntryIssue {
    NothingToLog,
    PagesNotPositive,
    PagesTooMany {
        limit: i64,
    },
    PageBeyondTotal {
        total: i64,
    },
    DurationTooLong,
    InFuture,
    /// The proposed time overlaps reading already recorded between these dates.
    Overlaps {
        start: SwiftDate,
        end: SwiftDate,
    },
}

/// One thing the user typed into "Add reading time": minutes, pages, or both, for one book. Pages
/// without minutes are stored on a one-second marker interval that credits no time, so they can sit
/// inside other sessions without ever counting towards a time goal.
#[derive(Clone, Debug, PartialEq)]
pub struct ManualReadingEntry {
    pub book_id: String,
    pub end: SwiftDate,
    /// Zero means pages only.
    pub seconds: f64,
    pub pages: Option<ManualPages>,
    /// The book's last page, when known; bounds a page range.
    pub total_pages: Option<i64>,
    pub timezone_id: String,
    pub session_id: String,
}

impl ManualReadingEntry {
    pub const MARKER_SPAN: f64 = 1.0;
    pub const MAXIMUM_SECONDS: f64 = 24.0 * 3_600.0;

    /// A new entry with a fresh session id.
    pub fn new(
        book_id: impl Into<String>,
        end: SwiftDate,
        seconds: f64,
        pages: Option<ManualPages>,
        total_pages: Option<i64>,
        timezone_id: impl Into<String>,
    ) -> Self {
        ManualReadingEntry {
            book_id: book_id.into(),
            end,
            seconds,
            pages,
            total_pages,
            timezone_id: timezone_id.into(),
            session_id: new_id(),
        }
    }

    pub fn is_pages_only(&self) -> bool {
        self.seconds <= 0.0 && self.pages.is_some()
    }

    pub fn start(&self) -> SwiftDate {
        let span = if self.seconds > 0.0 {
            self.seconds
        } else {
            Self::MARKER_SPAN
        };
        self.end.adding(-span)
    }

    /// The first reason this entry cannot be saved, or `None`. `existing` is the effective history.
    pub fn issue(&self, existing: &[ReadingInterval], now: SwiftDate) -> Option<ManualEntryIssue> {
        if !(self.seconds > 0.0 || self.pages.is_some()) {
            return Some(ManualEntryIssue::NothingToLog);
        }
        if !(self.seconds.is_finite() && self.seconds <= Self::MAXIMUM_SECONDS) {
            return Some(ManualEntryIssue::DurationTooLong);
        }
        if !(self.end <= now.adding(1.0)) {
            return Some(ManualEntryIssue::InFuture);
        }
        if let Some(pages) = self.pages {
            let positive = match pages {
                ManualPages::Count(count) => count > 0,
                ManualPages::Range { from, to } => from >= 0 && to > from,
            };
            if !positive {
                return Some(ManualEntryIssue::PagesNotPositive);
            }
            let limit = *ReadingGoalLimits::DAILY_PAGES.end();
            if pages.count() > limit {
                return Some(ManualEntryIssue::PagesTooMany { limit });
            }
            if let Some(total) = self.total_pages.filter(|t| *t > 0) {
                let last = match pages {
                    ManualPages::Count(count) => count,
                    ManualPages::Range { to, .. } => to,
                };
                if last > total {
                    return Some(ManualEntryIssue::PageBeyondTotal { total });
                }
            }
        }
        if self.seconds > 0.0 {
            let (start, end) = (self.start(), self.end);
            if let Some(clash) = existing.iter().find(|i| {
                i.disposition != IntervalDisposition::Excluded
                    && i.duration > 0.0
                    && i.end > start
                    && i.start < end
            }) {
                return Some(ManualEntryIssue::Overlaps {
                    start: clash.start,
                    end: clash.end,
                });
            }
        }
        None
    }

    /// Everything the store needs to save this entry. Call only for an entry with no issue.
    pub fn records(&self, now: SwiftDate) -> ManualEntryRecords {
        let interval = ReadingInterval {
            id: new_id(),
            session_id: self.session_id.clone(),
            book_id: self.book_id.clone(),
            start: self.start(),
            end: self.end,
            duration: self.seconds.max(0.0),
            timezone_id: self.timezone_id.clone(),
            mode: ReadingMode::Manual,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        };
        let mut events = vec![];
        if self.seconds > 0.0 {
            let mut event = AuditEvent::new(
                now,
                "manualAddition",
                "User-entered reading time; elapsed duration supplied manually.",
            );
            event.book_id = Some(self.book_id.clone());
            event.session_id = Some(self.session_id.clone());
            events.push(event);
        }
        let mut progress = None;
        if let Some(pages) = self.pages {
            let (from, to) = match pages {
                ManualPages::Range { from, to } => (Some(from), Some(to)),
                ManualPages::Count(_) => (None, None),
            };
            let count = pages.count();
            let noun = if count == 1 { "page" } else { "pages" };
            let mut event = AuditEvent::new(
                self.end,
                "manualPageAdjustment",
                format!("User logged {count} {noun} manually."),
            );
            event.book_id = Some(self.book_id.clone());
            event.session_id = Some(self.session_id.clone());
            event.page_adjustment = Some(ManualPageAdjustmentEvidence {
                pages: count,
                recorded_at: if self.end >= now { self.end } else { now },
                reason: "Pages logged manually".into(),
                from_page: from,
                to_page: to,
            });
            events.push(event);
            if let Some(to) = to {
                let total = self.total_pages.filter(|t| *t >= to);
                progress = Some(ProgressObservation {
                    id: new_id(),
                    book_id: self.book_id.clone(),
                    observed_at: self.end,
                    page: Some(to),
                    total_pages: total,
                    fraction: total.map(|t| to as f64 / t as f64),
                    location: None,
                    source: "manual-pages".into(),
                    reliable: true,
                    audio: None,
                    session_id: Some(self.session_id.clone()),
                });
            }
        }
        ManualEntryRecords {
            interval,
            events,
            progress,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub hour: u8,
    pub minute: u8,
}

/// Forgiving readers for the two things people type into the manual-entry form.
pub struct ManualEntryParsing;

impl ManualEntryParsing {
    /// "45", "1h 20m", "1h20", "90 min", "2 hours", "1.5h" and "1:30" (hours:minutes). Bare
    /// numbers are minutes.
    pub fn duration(text: &str) -> Option<f64> {
        let value = text.to_lowercase();
        let value = value.trim_matches(char::is_whitespace);
        if value.is_empty() {
            return None;
        }
        if value.contains(':') {
            let parts: Vec<&str> = value.split(':').collect();
            if !(2..=3).contains(&parts.len())
                || !parts
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                return None;
            }
            let hours: f64 = parts[0].parse().ok()?;
            let minutes: f64 = parts[1].parse().ok()?;
            if !(minutes < 60.0) {
                return None;
            }
            let seconds = if parts.len() == 3 {
                parts[2].parse().unwrap_or(60.0)
            } else {
                0.0
            };
            if !(seconds < 60.0) {
                return None;
            }
            return positive(hours * 3_600.0 + minutes * 60.0 + seconds);
        }
        let matches = number_unit_matches(value);
        if matches.is_empty() {
            return None;
        }
        let mut total = 0.0;
        for (offset, m) in matches.iter().enumerate().rev() {
            let number: f64 = value[m.number.clone()].parse().ok()?;
            match &value[m.unit.clone()] {
                "h" | "hr" | "hrs" | "hour" | "hours" => total += number * 3_600.0,
                unit @ ("m" | "min" | "mins" | "minute" | "minutes" | "") => {
                    // A unit-less number is minutes, but only as the last number ("1h20").
                    if unit.is_empty() && offset != matches.len() - 1 {
                        return None;
                    }
                    total += number * 60.0;
                }
                _ => return None,
            }
        }
        let mut cursor = 0;
        for m in &matches {
            if !value[cursor..m.whole.start]
                .chars()
                .all(|c| c.is_whitespace() || c == ',')
            {
                return None;
            }
            cursor = m.whole.end;
        }
        if !value[cursor..]
            .chars()
            .all(|c| c.is_whitespace() || c == ',')
        {
            return None;
        }
        positive(total)
    }

    /// "7:42 pm", "19:42", "742p", "7 pm", "12 am".
    pub fn clock(text: &str) -> Option<Clock> {
        let mut value: String = text
            .to_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '.')
            .collect();
        let mut meridiem: Option<bool> = None;
        for (suffix, is_pm) in [("am", false), ("pm", true), ("a", false), ("p", true)] {
            if value.ends_with(suffix) {
                value.truncate(value.len() - suffix.len());
                meridiem = Some(is_pm);
                break;
            }
        }
        if value.is_empty() || !value.chars().all(|c| c.is_ascii_digit() || c == ':') {
            return None;
        }
        let (mut hour, minute): (i64, i64);
        if value.contains(':') {
            let parts: Vec<&str> = value.split(':').collect();
            if parts.len() != 2 || parts[1].len() != 2 {
                return None;
            }
            hour = parts[0].parse().ok()?;
            minute = parts[1].parse().ok()?;
        } else {
            let number: i64 = value.parse().ok()?;
            match value.len() {
                1 | 2 => {
                    hour = number;
                    minute = 0;
                }
                3 | 4 => {
                    hour = number / 100;
                    minute = number % 100;
                }
                _ => return None,
            }
        }
        if !(0..=59).contains(&minute) {
            return None;
        }
        if let Some(is_pm) = meridiem {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = hour % 12 + if is_pm { 12 } else { 0 };
        }
        if !(0..=23).contains(&hour) {
            return None;
        }
        Some(Clock {
            hour: hour as u8,
            minute: minute as u8,
        })
    }
}

fn positive(seconds: f64) -> Option<f64> {
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

struct NumberUnit {
    whole: std::ops::Range<usize>,
    number: std::ops::Range<usize>,
    unit: std::ops::Range<usize>,
}

/// ICU's `\d`: decimal digits in any script. Non-ASCII digits then fail to parse as a number,
/// as `Double(_:)` does.
fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric())
}

/// The successive non-overlapping matches of `(\d+(?:\.\d+)?)\s*([a-z]*)`.
fn number_unit_matches(value: &str) -> Vec<NumberUnit> {
    let chars: Vec<(usize, char)> = value.char_indices().collect();
    let offset = |i: usize| chars.get(i).map_or(value.len(), |(o, _)| *o);
    let mut matches = vec![];
    let mut i = 0;
    while i < chars.len() {
        if !is_digit(chars[i].1) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && is_digit(chars[i].1) {
            i += 1;
        }
        if i + 1 < chars.len() && chars[i].1 == '.' && is_digit(chars[i + 1].1) {
            i += 1;
            while i < chars.len() && is_digit(chars[i].1) {
                i += 1;
            }
        }
        let number = offset(start)..offset(i);
        while i < chars.len() && chars[i].1.is_whitespace() {
            i += 1;
        }
        let unit_start = i;
        while i < chars.len() && chars[i].1.is_ascii_lowercase() {
            i += 1;
        }
        matches.push(NumberUnit {
            whole: offset(start)..offset(i),
            number,
            unit: offset(unit_start)..offset(i),
        });
    }
    matches
}
