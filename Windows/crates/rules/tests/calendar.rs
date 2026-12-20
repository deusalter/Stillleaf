//! `CalendarNavigationTests.swift`, plus DST behaviour of the Foundation calendar port in
//! America/New_York, Europe/London, Australia/Lord_Howe (30-minute DST) and America/Havana
//! (DST at midnight).
mod common;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{
    CalendarNavigation, CalendarScale, HistoryAtlas, ReadingStatistics, ZoneCalendar,
};

fn date(year: i64, month: i64, day: i64, hour: i64, zone: &str) -> SwiftDate {
    local(zone, year, month, day, hour, 0)
}

fn noon(year: i64, month: i64, day: i64) -> SwiftDate {
    date(year, month, day, 12, "UTC")
}

fn zone(id: &str) -> ZoneCalendar {
    ZoneCalendar::identified(id).unwrap()
}

// MARK: - CalendarNavigationTests

#[test]
fn month_grid_is_weekday_aligned_and_never_more_than_six_weeks() {
    let navigation = CalendarNavigation::new("UTC", noon(2024, 2, 15), CalendarScale::Month);
    let cells = navigation.month_cells();
    assert_eq!(cells.len(), 35);
    assert_eq!(
        navigation.day_key(cells.first().unwrap().date),
        "2024-01-28"
    );
    assert_eq!(navigation.day_key(cells.last().unwrap().date), "2024-03-02");
    assert_eq!(cells.iter().filter(|c| c.is_in_month).count(), 29);
}

#[test]
fn six_week_month_grid_stays_bounded() {
    let navigation = CalendarNavigation::new("UTC", noon(2020, 8, 15), CalendarScale::Month);
    let cells = navigation.month_cells();
    assert_eq!(cells.len(), 42);
    assert_eq!(
        navigation.day_key(cells.first().unwrap().date),
        "2020-07-26"
    );
    assert_eq!(navigation.day_key(cells.last().unwrap().date), "2020-09-05");
}

#[test]
fn scale_changes_keep_the_selected_anchor_date() {
    let mut navigation = CalendarNavigation::new("UTC", noon(2024, 2, 29), CalendarScale::Year);
    navigation.set_scale(CalendarScale::Month);
    assert_eq!(navigation.day_key(navigation.anchor()), "2024-02-29");
    navigation.select(navigation.anchor(), Some(CalendarScale::Day));
    assert_eq!(navigation.scale(), CalendarScale::Day);
    assert_eq!(navigation.title(), "Thursday, February 29, 2024");
}

#[test]
fn month_navigation_uses_leap_year_calendar_arithmetic() {
    let mut navigation = CalendarNavigation::new("UTC", noon(2024, 1, 31), CalendarScale::Month);
    navigation.move_by(1);
    assert_eq!(navigation.day_key(navigation.anchor()), "2024-02-29");
    assert_eq!(navigation.title(), "February 2024");
}

#[test]
fn month_navigation_retains_preferred_civil_day_after_clamp() {
    let mut navigation = CalendarNavigation::new("UTC", noon(2024, 1, 31), CalendarScale::Month);
    navigation.move_by(1);
    assert_eq!(navigation.day_key(navigation.anchor()), "2024-02-29");
    navigation.move_by(1);
    assert_eq!(navigation.day_key(navigation.anchor()), "2024-03-31");
    navigation.move_by(-2);
    assert_eq!(navigation.day_key(navigation.anchor()), "2024-01-31");
}

#[test]
fn same_timezone_assignment_does_not_reset_preferred_civil_day() {
    let mut navigation = CalendarNavigation::new("UTC", noon(2024, 1, 31), CalendarScale::Month);
    navigation.move_by(1);
    assert_eq!(navigation.day_key(navigation.anchor()), "2024-02-29");
    navigation.set_timezone_id("UTC");
    navigation.move_by(1);
    assert_eq!(navigation.day_key(navigation.anchor()), "2024-03-31");
}

#[test]
fn week_title_includes_both_years_when_week_crosses_new_year() {
    let navigation = CalendarNavigation::new("UTC", noon(2024, 12, 31), CalendarScale::Week);
    assert_eq!(navigation.title(), "Dec 29, 2024 \u{2013} Jan 4, 2025");
}

#[test]
fn year_contains_exactly_twelve_months() {
    let navigation = CalendarNavigation::new("UTC", noon(2024, 2, 29), CalendarScale::Year);
    let months = navigation.year_months();
    assert_eq!(months.len(), 12);
    assert_eq!(navigation.day_key(months[0]), "2024-01-01");
    assert_eq!(navigation.day_key(months[11]), "2024-12-01");
    assert_eq!(navigation.title(), "2024");
}

#[test]
fn week_and_day_boundaries_use_selected_timezone_across_dst() {
    let zone = "America/Los_Angeles";
    let mut navigation =
        CalendarNavigation::new(zone, date(2024, 3, 10, 12, zone), CalendarScale::Day);
    assert_close(navigation.period().duration, 23.0 * 3600.0, 0.01);
    assert_eq!(navigation.day_key(navigation.period().start), "2024-03-10");
    navigation.set_scale(CalendarScale::Week);
    let keys: Vec<String> = navigation
        .week_dates()
        .iter()
        .map(|d| navigation.day_key(*d))
        .collect();
    assert_eq!(
        keys,
        [
            "2024-03-10",
            "2024-03-11",
            "2024-03-12",
            "2024-03-13",
            "2024-03-14",
            "2024-03-15",
            "2024-03-16"
        ]
    );
}

#[test]
fn day_key_uses_configured_timezone_rather_than_process_timezone() {
    let instant = unix(1_704_070_800.0); // 2024-01-01 01:00 UTC
    let los_angeles = CalendarNavigation::new("America/Los_Angeles", instant, CalendarScale::Month);
    let tokyo = CalendarNavigation::new("Asia/Tokyo", instant, CalendarScale::Month);
    assert_eq!(los_angeles.day_key(instant), "2023-12-31");
    assert_eq!(tokyo.day_key(instant), "2024-01-01");
}

#[test]
fn timezone_change_refreshes_preferred_civil_day_for_month_and_year_moves() {
    let instant = unix(1_704_070_800.0);
    let mut month = CalendarNavigation::new("Asia/Tokyo", instant, CalendarScale::Month);
    month.set_timezone_id("America/Los_Angeles");
    month.move_by(1);
    assert_eq!(month.day_key(month.anchor()), "2024-01-31");

    let mut year = CalendarNavigation::new("Asia/Tokyo", instant, CalendarScale::Year);
    year.set_timezone_id("America/Los_Angeles");
    year.move_by(1);
    assert_eq!(year.day_key(year.anchor()), "2024-12-31");
}

// MARK: - America/New_York (02:00 → 03:00, 02:00 → 01:00)

#[test]
fn new_york_civil_days_are_23_and_25_hours() {
    let calendar = zone("America/New_York");
    let spring = calendar.day_interval(iso("2026-03-08T16:00:00Z"));
    assert_eq!(spring.start, iso("2026-03-08T05:00:00Z"));
    assert_eq!(spring.duration, 23.0 * 3600.0);
    let fall = calendar.day_interval(iso("2026-11-01T16:00:00Z"));
    assert_eq!(fall.start, iso("2026-11-01T04:00:00Z"));
    assert_eq!(fall.duration, 25.0 * 3600.0);
    // A skipped wall time lands after the gap; a repeated one is its first occurrence.
    assert_eq!(
        calendar.date_from(2026, 3, 8, 2, 30, 0),
        iso("2026-03-08T07:30:00Z")
    );
    assert_eq!(
        calendar.date_from(2026, 11, 1, 1, 30, 0),
        iso("2026-11-01T05:30:00Z")
    );
    // Adding a day keeps the wall-clock time.
    assert_eq!(
        calendar.add_days(iso("2026-03-07T17:00:00Z"), 1),
        iso("2026-03-08T16:00:00Z")
    );
    assert_eq!(
        calendar.add_days(iso("2026-03-07T07:30:00Z"), 1),
        iso("2026-03-08T07:30:00Z")
    );
}

#[test]
fn new_york_reading_time_splits_at_local_midnight_by_elapsed_time() {
    let zone_id = "America/New_York";
    // 23:00 EST on March 7 to 04:00 EDT on March 8: four elapsed hours.
    let start = iso("2026-03-08T04:00:00Z");
    let end = iso("2026-03-08T08:00:00Z");
    let read = interval(
        "i",
        "s",
        "b",
        start,
        end,
        14_400.0,
        zone_id,
        ReadingMode::Automatic,
    );
    let days = ReadingStatistics::daily(&[read], &[], zone_id, start, end);
    assert_eq!(
        days.iter().map(|d| d.day.as_str()).collect::<Vec<_>>(),
        ["2026-03-07", "2026-03-08"]
    );
    assert_close(days[0].credited_seconds, 3_600.0, 1e-9);
    assert_close(days[1].credited_seconds, 10_800.0, 1e-9);

    // The repeated hour on November 1 belongs to one day and is credited once per elapsed second.
    let repeated = interval(
        "r",
        "s",
        "b",
        iso("2026-11-01T05:30:00Z"),
        iso("2026-11-01T06:30:00Z"),
        3_600.0,
        zone_id,
        ReadingMode::Automatic,
    );
    let days = ReadingStatistics::daily(
        &[repeated],
        &[],
        zone_id,
        iso("2026-11-01T05:30:00Z"),
        iso("2026-11-01T06:30:00Z"),
    );
    assert_eq!(days.len(), 1);
    assert_eq!(days[0].day, "2026-11-01");
    assert_close(days[0].credited_seconds, 3_600.0, 1e-9);
}

// MARK: - Europe/London (01:00 → 02:00, 02:00 → 01:00)

#[test]
fn london_day_keys_and_gap_arithmetic() {
    let calendar = zone("Europe/London");
    assert_eq!(calendar.day_key(iso("2026-03-29T23:30:00Z")), "2026-03-30");
    assert_eq!(calendar.day_key(iso("2026-10-25T23:30:00Z")), "2026-10-25");
    assert_eq!(
        calendar.start_of_day(iso("2026-03-29T12:00:00Z")),
        iso("2026-03-29T00:00:00Z")
    );
    assert_eq!(
        calendar.start_of_day(iso("2026-03-30T12:00:00Z")),
        iso("2026-03-29T23:00:00Z")
    );
    assert_eq!(
        calendar.date_from(2026, 3, 29, 1, 30, 0),
        iso("2026-03-29T01:30:00Z")
    );
    // 01:30 GMT + 1 day is the skipped 01:30, read forward to 02:30 BST.
    assert_eq!(
        calendar.add_days(iso("2026-03-28T01:30:00Z"), 1),
        iso("2026-03-29T01:30:00Z")
    );
    assert_eq!(
        calendar.add_days(iso("2026-03-28T12:00:00Z"), 1),
        iso("2026-03-29T11:00:00Z")
    );
    // 01:30 BST + 1 day on the fall-back day is the first 01:30.
    assert_eq!(
        calendar.add_days(iso("2026-10-24T00:30:00Z"), 1),
        iso("2026-10-25T00:30:00Z")
    );
    assert_eq!(
        calendar.day_interval(iso("2026-10-25T12:00:00Z")).duration,
        25.0 * 3600.0
    );
}

#[test]
fn london_atlas_days_follow_the_local_calendar() {
    let start = iso("2026-03-28T23:30:00Z"); // 23:30 GMT
    let end = iso("2026-03-29T01:30:00Z"); // 02:30 BST
    let read = interval(
        "i",
        "s",
        "b",
        start,
        end,
        3_600.0,
        "Europe/London",
        ReadingMode::Manual,
    );
    let period = stillleaf_rules::DateInterval::new(
        iso("2026-03-28T00:00:00Z"),
        iso("2026-03-29T23:00:00Z"),
    );
    let days = HistoryAtlas::days(&[read], &[], period, "Europe/London");
    assert_eq!(
        days.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(),
        ["2026-03-28", "2026-03-29"]
    );
    assert_close(days[0].credited_seconds(), 900.0, 1e-9);
    assert_close(days[1].credited_seconds(), 2_700.0, 1e-9);
}

// MARK: - Australia/Lord_Howe (+10:30 ↔ +11:00 at 02:00)

#[test]
fn lord_howe_half_hour_dst_days_are_23_5_and_24_5_hours() {
    let calendar = zone("Australia/Lord_Howe");
    let spring = calendar.day_interval(iso("2026-10-04T01:00:00Z"));
    assert_eq!(spring.start, iso("2026-10-03T13:30:00Z"));
    assert_eq!(spring.duration, 23.5 * 3600.0);
    let autumn = calendar.day_interval(iso("2026-04-05T01:00:00Z"));
    assert_eq!(autumn.start, iso("2026-04-04T13:00:00Z"));
    assert_eq!(autumn.duration, 24.5 * 3600.0);
    // 02:15 is skipped and reads as 02:45 +11:00.
    assert_eq!(
        calendar.date_from(2026, 10, 4, 2, 15, 0),
        iso("2026-10-03T15:45:00Z")
    );
    let c = calendar.components(iso("2026-10-03T15:45:00Z"));
    assert_eq!((c.hour, c.minute), (2, 45));
    // Day addition keeps the wall clock across the half-hour shift.
    assert_eq!(
        calendar.add_days(iso("2026-10-03T01:30:00Z"), 1),
        iso("2026-10-04T01:00:00Z")
    );
}

#[test]
fn lord_howe_reading_time_splits_at_local_midnight() {
    let zone_id = "Australia/Lord_Howe";
    // 23:00 +10:30 on October 3 to 03:00 +11:00 on October 4: three and a half elapsed hours.
    let start = iso("2026-10-03T12:30:00Z");
    let end = iso("2026-10-03T16:00:00Z");
    let read = interval(
        "i",
        "s",
        "b",
        start,
        end,
        12_600.0,
        zone_id,
        ReadingMode::Automatic,
    );
    let days = ReadingStatistics::daily(&[read], &[], zone_id, start, end);
    assert_eq!(
        days.iter().map(|d| d.day.as_str()).collect::<Vec<_>>(),
        ["2026-10-03", "2026-10-04"]
    );
    assert_close(days[0].credited_seconds, 3_600.0, 1e-9);
    assert_close(days[1].credited_seconds, 9_000.0, 1e-9);
}

// MARK: - America/Havana (00:00 → 01:00 in March, 01:00 → 00:00 when DST ends)

#[test]
fn havana_start_of_day_is_the_first_instant_when_midnight_is_skipped() {
    let calendar = zone("America/Havana");
    let first = calendar.start_of_day(iso("2026-03-08T17:00:00Z"));
    assert_eq!(first, iso("2026-03-08T05:00:00Z"));
    assert_eq!(calendar.components(first).hour, 1);
    assert_eq!(calendar.day_key(first), "2026-03-08");
    assert_eq!(calendar.day_key(first.adding(-1.0)), "2026-03-07");
    assert_eq!(calendar.date_from(2026, 3, 8, 0, 0, 0), first);
    let day = calendar.day_interval(first);
    assert_eq!(day.duration, 23.0 * 3600.0);
    // Midnight repeats when DST ends (the bundled tzdb has no 2026 fall-back for Cuba; the next
    // are 2027-11-07 and 2028-11-05): the day starts at its first occurrence and lasts 25 hours.
    let fall = calendar.day_interval(iso("2028-11-05T17:00:00Z"));
    assert_eq!(fall.start, iso("2028-11-05T04:00:00Z"));
    assert_eq!(fall.duration, 25.0 * 3600.0);
}

#[test]
fn havana_day_addition_keeps_wall_time_as_foundation_does() {
    let calendar = zone("America/Havana");
    // Midnight + 1 day is the skipped midnight, read forward to 01:00 CDT.
    assert_eq!(
        calendar.add_days(iso("2026-03-07T05:00:00Z"), 1),
        iso("2026-03-08T05:00:00Z")
    );
    // From 01:00 CDT, one day later is 01:00 CDT again, not the next midnight.
    assert_eq!(
        calendar.add_days(iso("2026-03-08T05:00:00Z"), 1),
        iso("2026-03-09T05:00:00Z")
    );
}

#[test]
fn havana_daily_bins_reproduce_foundations_wall_clock_day_steps() {
    // `ReadingStatistics.daily` steps from one day start to the next with
    // `date(byAdding: .day, value: 1, to:)`. After the March gap the Mac's bins therefore begin at
    // 01:00, not midnight, and a range ending on a later day stops one bin short. These
    // expectations pin the Mac's behaviour so both platforms report the same totals.
    let zone_id = "America/Havana";
    let from = iso("2026-03-07T17:00:00Z");
    let through = iso("2026-03-10T17:00:00Z");
    // 00:30–00:45 CDT on March 9, inside the Mac's March 8 bin (01:00 March 8 → 01:00 March 9).
    let read = interval(
        "i",
        "s",
        "b",
        iso("2026-03-09T04:30:00Z"),
        iso("2026-03-09T04:45:00Z"),
        900.0,
        zone_id,
        ReadingMode::Automatic,
    );
    let days = ReadingStatistics::daily(&[read], &[], zone_id, from, through);
    assert_eq!(
        days.iter().map(|d| d.day.as_str()).collect::<Vec<_>>(),
        ["2026-03-07", "2026-03-08", "2026-03-09"]
    );
    assert_eq!(days[1].credited_seconds, 900.0);
    assert_eq!(days[2].credited_seconds, 0.0);
}
