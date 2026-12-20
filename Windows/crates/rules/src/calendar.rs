//! Foundation's Gregorian `Calendar` arithmetic on `SwiftDate`s, in an IANA time zone.
//!
//! The Mac decides which civil day a moment belongs to, where a day starts and what "one day
//! later" means with `Calendar(identifier: .gregorian)`. Totals, goals and streaks only agree with
//! the Mac if every one of those answers agrees, including across DST, so this module reproduces
//! Foundation's rules rather than jiff's:
//!
//! - **Components** (`dateComponents`): the zone's offset at the instant, seconds floored.
//! - **Composing a wall time** (`date(from:)`, `startOfDay`, period starts): a time skipped by a
//!   gap is read with the offset in force *before* the transition, so it lands after the gap
//!   (02:30 → 03:30; a missing midnight → the first instant of the day). A repeated time is its
//!   first occurrence.
//! - **Adding days or weeks** (`date(byAdding: .day…)`): ICU's "keep wall time invariant" add,
//!   which swift-foundation ported: add 86400 s per day, then correct by the change in UTC offset
//!   unless that would move a skipped wall time backwards. The wall-clock time of day is kept, so
//!   adding a day to 01:00 gives 01:00 even where the next midnight exists.
//! - **Adding months or years**: change the civil fields, clamp the day to the month, compose
//!   again; a repeated time resolves to the later occurrence, as ICU's field arithmetic does.
//!
//! Foundation uses the Julian calendar before 1582-10-15; this is proleptic Gregorian throughout.
//! Journal dates are validated to 1900–2200, so the difference never arises.

use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::Timestamp;
use serde::Serialize;
use stillleaf_core::SwiftDate;

const REFERENCE_UNIX: i64 = 978_307_200;
const DAY: i64 = 86_400;

/// `TimeZone(identifier:)`, answered from jiff's bundled tz database.
pub fn time_zone(identifier: &str) -> Option<TimeZone> {
    if identifier.is_empty() {
        return None;
    }
    TimeZone::get(identifier).ok()
}

/// Swift's `DateInterval`: a start and a duration; `end` is derived, as in Foundation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct DateInterval {
    pub start: SwiftDate,
    pub duration: f64,
}

impl DateInterval {
    /// `DateInterval(start:end:)`.
    pub fn new(start: SwiftDate, end: SwiftDate) -> Self {
        DateInterval {
            start,
            duration: end.since(start),
        }
    }

    /// `DateInterval(start:duration:)`.
    pub fn with_duration(start: SwiftDate, duration: f64) -> Self {
        DateInterval { start, duration }
    }

    pub fn end(&self) -> SwiftDate {
        self.start.adding(self.duration)
    }
}

/// The civil fields of one instant in one zone. `weekday` is Foundation's: 1 is Sunday.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalDateTime {
    pub year: i64,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// The part of the second below the floored `second`, in seconds.
    pub fraction: f64,
    pub weekday: u8,
}

/// A Gregorian calendar in one time zone, with Foundation's semantics (see the module note).
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneCalendar {
    zone: TimeZone,
}

impl ZoneCalendar {
    pub fn new(zone: TimeZone) -> Self {
        ZoneCalendar { zone }
    }

    pub fn utc() -> Self {
        ZoneCalendar::new(TimeZone::UTC)
    }

    /// `TimeZone(identifier:)`, or `None` for an unknown id.
    pub fn identified(identifier: &str) -> Option<Self> {
        time_zone(identifier).map(ZoneCalendar::new)
    }

    /// The statistics calendar: `TimeZone(identifier:) ?? TimeZone(secondsFromGMT: 0)`.
    pub fn reporting(identifier: &str) -> Self {
        Self::identified(identifier).unwrap_or_else(Self::utc)
    }

    /// The History calendar: `TimeZone(identifier:) ?? .current`.
    pub fn display(identifier: &str) -> Self {
        Self::identified(identifier).unwrap_or_else(|| ZoneCalendar::new(TimeZone::system()))
    }

    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    // MARK: - Components

    /// `dateComponents([.year, .month, .day, .hour, .minute, .second, .weekday], from:)`.
    pub fn components(&self, date: SwiftDate) -> LocalDateTime {
        let (local, fraction) = self.local_seconds(date);
        let days = local.div_euclid(DAY);
        let seconds = local.rem_euclid(DAY);
        let (year, month, day) = civil_from_days(days);
        LocalDateTime {
            year,
            month,
            day,
            hour: (seconds / 3_600) as u8,
            minute: (seconds % 3_600 / 60) as u8,
            second: (seconds % 60) as u8,
            fraction,
            weekday: ((days + 4).rem_euclid(7) + 1) as u8,
        }
    }

    /// `yyyy-MM-dd` of the civil day containing `date`.
    pub fn day_key(&self, date: SwiftDate) -> String {
        let c = self.components(date);
        format!("{:04}-{:02}-{:02}", c.year, c.month, c.day)
    }

    /// `calendar.component(.weekday, from:)`: 1 is Sunday.
    pub fn weekday(&self, date: SwiftDate) -> u8 {
        self.components(date).weekday
    }

    /// `isDate(_:inSameDayAs:)`.
    pub fn is_same_day(&self, lhs: SwiftDate, rhs: SwiftDate) -> bool {
        let (l, r) = (self.components(lhs), self.components(rhs));
        (l.year, l.month, l.day) == (r.year, r.month, r.day)
    }

    /// `isDate(_:equalTo:toGranularity: .month)`.
    pub fn is_same_month(&self, lhs: SwiftDate, rhs: SwiftDate) -> bool {
        let (l, r) = (self.components(lhs), self.components(rhs));
        (l.year, l.month) == (r.year, r.month)
    }

    /// `range(of: .day, in: .month, for:).count`.
    pub fn days_in_month(&self, date: SwiftDate) -> u8 {
        let c = self.components(date);
        days_in_month(c.year, c.month)
    }

    // MARK: - Composing

    /// `date(from: DateComponents(year:month:day:hour:minute:second:))`. Out-of-range months and
    /// days roll over as Foundation's lenient composition does.
    pub fn date_from(
        &self,
        year: i64,
        month: i64,
        day: i64,
        hour: i64,
        minute: i64,
        second: i64,
    ) -> SwiftDate {
        let local = local_from_fields(year, month, day, hour, minute, second);
        from_unix_second(self.resolve_local(local, false))
    }

    /// `startOfDay(for:)`: local midnight, or the first instant of the day when midnight is skipped.
    pub fn start_of_day(&self, date: SwiftDate) -> SwiftDate {
        let (local, _) = self.local_seconds(date);
        let midnight = local.div_euclid(DAY) * DAY;
        from_unix_second(self.resolve_local(midnight, false))
    }

    /// `dateInterval(of: .day, for:)`.
    pub fn day_interval(&self, date: SwiftDate) -> DateInterval {
        let start = self.start_of_day(date);
        let end = self.start_of_day(self.add_days(start, 1));
        DateInterval::new(start, end)
    }

    /// `dateInterval(of: .weekOfYear, for:)` with `firstWeekday` 1 (Sunday), as en_US_POSIX has.
    pub fn week_interval(&self, date: SwiftDate) -> DateInterval {
        let (local, _) = self.local_seconds(date);
        let day = local.div_euclid(DAY);
        let weekday = (day + 4).rem_euclid(7) + 1;
        let first = day - (weekday - 1).rem_euclid(7);
        let start = from_unix_second(self.resolve_local(first * DAY, false));
        let end = from_unix_second(self.resolve_local((first + 7) * DAY, false));
        DateInterval::new(start, end)
    }

    /// `dateInterval(of: .month, for:)`.
    pub fn month_interval(&self, date: SwiftDate) -> DateInterval {
        let c = self.components(date);
        let start = self.date_from(c.year, c.month as i64, 1, 0, 0, 0);
        let end = self.date_from(c.year, c.month as i64 + 1, 1, 0, 0, 0);
        DateInterval::new(start, end)
    }

    /// `dateInterval(of: .year, for:)`.
    pub fn year_interval(&self, date: SwiftDate) -> DateInterval {
        let c = self.components(date);
        let start = self.date_from(c.year, 1, 1, 0, 0, 0);
        let end = self.date_from(c.year + 1, 1, 1, 0, 0, 0);
        DateInterval::new(start, end)
    }

    /// `date(bySettingHour:minute:second:of:)` with its defaults (`.nextTime`, `.first`): a time
    /// skipped by a gap becomes the first instant after the gap; a repeated time its first occurrence.
    pub fn set_time(&self, day: SwiftDate, hour: i64, minute: i64, second: i64) -> SwiftDate {
        let (local, _) = self.local_seconds(day);
        let target = local.div_euclid(DAY) * DAY + hour * 3_600 + minute * 60 + second;
        match self.ambiguity(target) {
            Some(AmbiguousOffset::Gap { after, .. }) => {
                let probe = target - after.seconds() as i64;
                let transition = Timestamp::from_second(probe)
                    .ok()
                    .and_then(|ts| self.zone.following(ts).next())
                    .map(|t| t.timestamp().as_second());
                match transition {
                    Some(seconds) => from_unix_second(seconds),
                    None => from_unix_second(self.resolve_local(target, false)),
                }
            }
            _ => from_unix_second(self.resolve_local(target, false)),
        }
    }

    // MARK: - Arithmetic

    /// `date(byAdding: .day, value: days, to:)`: ICU's wall-time-invariant add.
    pub fn add_days(&self, date: SwiftDate, days: i64) -> SwiftDate {
        if days == 0 {
            return date;
        }
        let previous_offset = self.offset_for(date);
        let previous_wall = wall_millis(date, previous_offset);
        let t = date.adding(days as f64 * DAY as f64);
        let new_offset = self.offset_for(t);
        let mut new_wall = wall_millis(t, new_offset);
        if new_wall == previous_wall || new_offset == previous_offset {
            return t;
        }
        // A UTC offset change of more than a day (Samoa, 2011) must not roll the date.
        let adjustment = (previous_offset - new_offset) % DAY;
        let mut result = t;
        if adjustment != 0 {
            result = t.adding(adjustment as f64);
            new_wall = wall_millis(result, self.offset_for(result));
        }
        // A wall time skipped by a gap keeps the later reading (ICU's UCAL_WALLTIME_LAST).
        if new_wall != previous_wall && adjustment < 0 {
            result = t;
        }
        result
    }

    /// `date(byAdding: .weekOfYear, value: weeks, to:)`.
    pub fn add_weeks(&self, date: SwiftDate, weeks: i64) -> SwiftDate {
        self.add_days(date, weeks * 7)
    }

    /// `date(byAdding: .month, value: months, to:)`.
    pub fn add_months(&self, date: SwiftDate, months: i64) -> SwiftDate {
        if months == 0 {
            return date;
        }
        let c = self.components(date);
        let index = c.year * 12 + (c.month as i64 - 1) + months;
        self.recompose(&c, index.div_euclid(12), index.rem_euclid(12) as u8 + 1)
    }

    /// `date(byAdding: .year, value: years, to:)`.
    pub fn add_years(&self, date: SwiftDate, years: i64) -> SwiftDate {
        if years == 0 {
            return date;
        }
        let c = self.components(date);
        self.recompose(&c, c.year + years, c.month)
    }

    fn recompose(&self, c: &LocalDateTime, year: i64, month: u8) -> SwiftDate {
        let day = c.day.min(days_in_month(year, month));
        let local = local_from_fields(
            year,
            month as i64,
            day as i64,
            c.hour as i64,
            c.minute as i64,
            c.second as i64,
        );
        from_unix_second(self.resolve_local(local, true)).adding(c.fraction)
    }

    // MARK: - Zone lookups

    /// The UTC offset in force at `date`, in seconds.
    pub fn offset_for(&self, date: SwiftDate) -> i64 {
        self.offset_at(unix_second(date))
    }

    fn offset_at(&self, unix: i64) -> i64 {
        let clamped = unix.clamp(Timestamp::MIN.as_second(), Timestamp::MAX.as_second());
        match Timestamp::from_second(clamped) {
            Ok(timestamp) => self.zone.to_offset(timestamp).seconds() as i64,
            Err(_) => 0,
        }
    }

    /// Seconds since 1970 on the local wall clock, and the sub-second remainder.
    fn local_seconds(&self, date: SwiftDate) -> (i64, f64) {
        let reference = date.reference();
        let whole = reference.floor();
        let fraction = if reference.is_finite() {
            reference - whole
        } else {
            0.0
        };
        let unix = (whole as i64).saturating_add(REFERENCE_UNIX);
        (unix.saturating_add(self.offset_at(unix)), fraction)
    }

    fn ambiguity(&self, local: i64) -> Option<AmbiguousOffset> {
        let timestamp = Timestamp::from_second(local).ok()?;
        let civil = TimeZone::UTC.to_datetime(timestamp);
        Some(self.zone.to_ambiguous_timestamp(civil).offset())
    }

    /// The UTC second for a local wall time: a skipped time reads with the offset before the
    /// transition; a repeated time is its first occurrence, or its last when `latter_on_fold`.
    fn resolve_local(&self, local: i64, latter_on_fold: bool) -> i64 {
        let offset = match self.ambiguity(local) {
            Some(AmbiguousOffset::Unambiguous { offset }) => offset.seconds() as i64,
            Some(AmbiguousOffset::Gap { before, .. }) => before.seconds() as i64,
            Some(AmbiguousOffset::Fold { before, after }) => {
                if latter_on_fold {
                    after.seconds() as i64
                } else {
                    before.seconds() as i64
                }
            }
            None => self.offset_at(local),
        };
        local - offset
    }
}

fn unix_second(date: SwiftDate) -> i64 {
    (date.reference().floor() as i64).saturating_add(REFERENCE_UNIX)
}

fn from_unix_second(seconds: i64) -> SwiftDate {
    SwiftDate::from_reference((seconds - REFERENCE_UNIX) as f64)
}

/// ICU's `UCAL_MILLISECONDS_IN_DAY` for a UTC offset.
fn wall_millis(date: SwiftDate, offset: i64) -> i64 {
    let millis = ((date.reference() + offset as f64) * 1000.0).floor() as i64;
    millis.rem_euclid(DAY * 1000)
}

fn local_from_fields(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
    let index = year * 12 + (month - 1);
    let (year, month) = (index.div_euclid(12), index.rem_euclid(12) + 1);
    let days = days_from_civil(year, month, 1) + (day - 1);
    days * DAY + hour * 3_600 + minute * 60 + second
}

pub fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap_year(year) => 29,
        _ => 28,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The proleptic Gregorian date `days` after 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u8,
        day as u8,
    )
}

/// `max(_:_:)` on dates, returning the second when equal as Swift does.
pub(crate) fn max_date(lhs: SwiftDate, rhs: SwiftDate) -> SwiftDate {
    if rhs >= lhs {
        rhs
    } else {
        lhs
    }
}

/// `min(_:_:)` on dates, returning the first when equal as Swift does.
pub(crate) fn min_date(lhs: SwiftDate, rhs: SwiftDate) -> SwiftDate {
    if rhs < lhs {
        rhs
    } else {
        lhs
    }
}

/// Total order on dates for sorting; NaN (never stored) sorts as equal.
pub(crate) fn cmp_dates(lhs: SwiftDate, rhs: SwiftDate) -> std::cmp::Ordering {
    lhs.partial_cmp(&rhs).unwrap_or(std::cmp::Ordering::Equal)
}
