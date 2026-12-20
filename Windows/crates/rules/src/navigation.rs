//! History's calendar navigation (`CalendarNavigation.swift`).

use serde::Serialize;
use stillleaf_core::SwiftDate;

use crate::calendar::{DateInterval, ZoneCalendar};

/// The presentation scale for reading history. Dates remain absolute instants; this only decides
/// which calendar period is visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CalendarScale {
    Day,
    Week,
    Month,
    Year,
}

impl CalendarScale {
    pub const ALL: [CalendarScale; 4] = [Self::Day, Self::Week, Self::Month, Self::Year];

    pub fn id(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Day => "Day",
            Self::Week => "Week",
            Self::Month => "Month",
            Self::Year => "Year",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarMonthCell {
    pub date: SwiftDate,
    pub is_in_month: bool,
}

/// Calendar-safe navigation for History. It uses calendar arithmetic, so a move across daylight
/// saving time or a leap day keeps the user's local calendar anchor meaningful. Weeks start on
/// Sunday, as the Mac's en_US_POSIX calendar has them.
#[derive(Clone, Debug)]
pub struct CalendarNavigation {
    timezone_id: String,
    anchor: SwiftDate,
    scale: CalendarScale,
    preferred_day: u8,
    calendar: ZoneCalendar,
}

impl PartialEq for CalendarNavigation {
    fn eq(&self, other: &Self) -> bool {
        self.timezone_id == other.timezone_id
            && self.anchor == other.anchor
            && self.scale == other.scale
            && self.preferred_day == other.preferred_day
    }
}

impl CalendarNavigation {
    pub fn new(timezone_id: &str, anchor: SwiftDate, scale: CalendarScale) -> Self {
        let calendar = ZoneCalendar::display(timezone_id);
        CalendarNavigation {
            timezone_id: timezone_id.to_owned(),
            anchor,
            scale,
            preferred_day: calendar.components(anchor).day,
            calendar,
        }
    }

    pub fn timezone_id(&self) -> &str {
        &self.timezone_id
    }

    /// Keeps the same instant when the zone changes, but later month and year moves honour its
    /// newly displayed local day.
    pub fn set_timezone_id(&mut self, timezone_id: &str) {
        if timezone_id == self.timezone_id {
            return;
        }
        self.timezone_id = timezone_id.to_owned();
        self.calendar = ZoneCalendar::display(timezone_id);
        self.preferred_day = self.calendar.components(self.anchor).day;
    }

    pub fn anchor(&self) -> SwiftDate {
        self.anchor
    }

    pub fn scale(&self) -> CalendarScale {
        self.scale
    }

    pub fn calendar(&self) -> &ZoneCalendar {
        &self.calendar
    }

    pub fn period_start(&self) -> SwiftDate {
        match self.scale {
            CalendarScale::Day => self.calendar.start_of_day(self.anchor),
            _ => self.period().start,
        }
    }

    pub fn period(&self) -> DateInterval {
        match self.scale {
            CalendarScale::Day => self.calendar.day_interval(self.anchor),
            CalendarScale::Week => self.calendar.week_interval(self.anchor),
            CalendarScale::Month => self.calendar.month_interval(self.anchor),
            CalendarScale::Year => self.calendar.year_interval(self.anchor),
        }
    }

    /// The period's heading in US English. The Mac formats with the user's locale; Windows
    /// localizes in its UI layer.
    pub fn title(&self) -> String {
        let format =
            |date: SwiftDate, pattern: TitlePattern| format_date(&self.calendar, date, pattern);
        match self.scale {
            CalendarScale::Day => format(self.period_start(), TitlePattern::FullDay),
            CalendarScale::Week => {
                let period = self.period();
                let final_day = self.calendar.add_days(period.end(), -1);
                let same_year = self.calendar.components(period.start).year
                    == self.calendar.components(final_day).year;
                let start = format(
                    period.start,
                    if same_year {
                        TitlePattern::ShortDay
                    } else {
                        TitlePattern::ShortDayYear
                    },
                );
                let end = format(final_day, TitlePattern::ShortDayYear);
                format!("{start} \u{2013} {end}")
            }
            CalendarScale::Month => format(self.period_start(), TitlePattern::MonthYear),
            CalendarScale::Year => format(self.period_start(), TitlePattern::Year),
        }
    }

    pub fn week_dates(&self) -> Vec<SwiftDate> {
        let start = self.period_start();
        (0..7)
            .map(|offset| self.calendar.add_days(start, offset))
            .collect()
    }

    pub fn year_months(&self) -> Vec<SwiftDate> {
        let start = self.calendar.year_interval(self.anchor).start;
        (0..12)
            .map(|offset| self.calendar.add_months(start, offset))
            .collect()
    }

    /// Weekday-aligned cells for the visible month: complete weeks, never more than six.
    pub fn month_cells(&self) -> Vec<CalendarMonthCell> {
        let calendar = &self.calendar;
        let month_start = calendar.month_interval(self.anchor).start;
        let weekday_offset = (calendar.weekday(month_start) as i64 - 1 + 7) % 7;
        let grid_start = calendar.add_days(month_start, -weekday_offset);
        let used_days = weekday_offset + calendar.days_in_month(month_start) as i64;
        let count = 42.min((used_days + 6) / 7 * 7);
        (0..count)
            .map(|offset| {
                let date = calendar.add_days(grid_start, offset);
                CalendarMonthCell {
                    date,
                    is_in_month: calendar.is_same_month(date, month_start),
                }
            })
            .collect()
    }

    pub fn day_key(&self, date: SwiftDate) -> String {
        self.calendar.day_key(date)
    }

    pub fn is_same_day(&self, lhs: SwiftDate, rhs: SwiftDate) -> bool {
        self.calendar.is_same_day(lhs, rhs)
    }

    pub fn set_scale(&mut self, scale: CalendarScale) {
        self.scale = scale;
    }

    pub fn select(&mut self, date: SwiftDate, scale: Option<CalendarScale>) {
        self.anchor = date;
        self.preferred_day = self.calendar.components(date).day;
        if let Some(scale) = scale {
            self.scale = scale;
        }
    }

    /// Moves by `value` periods. Month and year moves keep the preferred day of the month,
    /// clamped to the target month, so January 31 → February 29 → March 31.
    pub fn move_by(&mut self, value: i64) {
        let calendar = &self.calendar;
        let shifted = match self.scale {
            CalendarScale::Day => calendar.add_days(self.anchor, value),
            CalendarScale::Week => calendar.add_weeks(self.anchor, value),
            CalendarScale::Month => calendar.add_months(self.anchor, value),
            CalendarScale::Year => calendar.add_years(self.anchor, value),
        };
        if matches!(self.scale, CalendarScale::Month | CalendarScale::Year) {
            let c = calendar.components(shifted);
            let day = self.preferred_day.min(calendar.days_in_month(shifted));
            self.anchor = calendar
                .date_from(
                    c.year,
                    c.month as i64,
                    day as i64,
                    c.hour as i64,
                    c.minute as i64,
                    c.second as i64,
                )
                .adding(c.fraction);
        } else {
            self.anchor = shifted;
            self.preferred_day = calendar.components(shifted).day;
        }
    }

    pub fn go_to_today(&mut self, now: SwiftDate) {
        self.anchor = now;
        self.preferred_day = self.calendar.components(now).day;
    }
}

#[derive(Clone, Copy)]
enum TitlePattern {
    /// `EEEE, MMMM d, yyyy`
    FullDay,
    /// `MMM d`
    ShortDay,
    /// `MMM d, yyyy`
    ShortDayYear,
    /// `MMMM yyyy`
    MonthYear,
    /// `yyyy`
    Year,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn format_date(calendar: &ZoneCalendar, date: SwiftDate, pattern: TitlePattern) -> String {
    let c = calendar.components(date);
    let month = MONTHS[(c.month as usize).saturating_sub(1) % 12];
    let short_month = &month[..3];
    let weekday = WEEKDAYS[(c.weekday as usize).saturating_sub(1) % 7];
    let year = format!("{:04}", c.year);
    match pattern {
        TitlePattern::FullDay => format!("{weekday}, {month} {}, {year}", c.day),
        TitlePattern::ShortDay => format!("{short_month} {}", c.day),
        TitlePattern::ShortDayYear => format!("{short_month} {}, {year}", c.day),
        TitlePattern::MonthYear => format!("{month} {year}"),
        TitlePattern::Year => year,
    }
}
