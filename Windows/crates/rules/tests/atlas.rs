//! `HistoryAtlasTests.swift` and `HistoryAtlasPresentationTests.swift`.
mod common;

use std::collections::HashSet;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{
    BookHistory, CalendarNavigation, CalendarScale, DateInterval, HistoryAtlas, HistoryAtlasCache,
    HistoryAtlasKey, HistoryAtlasPeriod, HistoryAtlasRequestGate, HistoryAtlasSource, PageFilter,
    PageStatistics, ReadingSessionGroup, ReadingSessionGrouping,
};

const LOCALE: &str = "en_US";

fn audio(position: f64) -> AudiobookProgress {
    AudiobookProgress {
        position_seconds: position,
        duration_seconds: 10_000.0,
    }
}

fn listened(book: &str, at: SwiftDate, position: f64, session: &str) -> ProgressObservation {
    ProgressObservation {
        audio: Some(audio(position)),
        session_id: Some(session.into()),
        ..progress(book, at, "audio")
    }
}

// MARK: - HistoryAtlasTests

#[test]
fn cross_midnight_uses_corrected_duration_across_spring_dst() {
    let zone = "America/Los_Angeles";
    let read = interval(
        "i",
        "s",
        "b",
        iso("2026-03-08T07:30:00Z"),
        iso("2026-03-08T10:30:00Z"),
        5_400.0,
        zone,
        ReadingMode::Manual,
    );
    let period = DateInterval::new(iso("2026-03-07T08:00:00Z"), iso("2026-03-09T07:00:00Z"));
    let days = HistoryAtlas::days(&[read], &[], period, zone);
    assert_eq!(
        days.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(),
        ["2026-03-07", "2026-03-08"]
    );
    assert_close(days[0].credited_seconds(), 900.0, 0.001);
    assert_close(days[1].credited_seconds(), 4_500.0, 0.001);
}

#[test]
fn fall_dst_and_half_open_end_do_not_create_extra_day() {
    let zone = "America/Los_Angeles";
    let (start, end) = (iso("2026-11-01T07:00:00Z"), iso("2026-11-02T08:00:00Z"));
    let read = interval(
        "i",
        "s",
        "b",
        start,
        end,
        7_200.0,
        zone,
        ReadingMode::Manual,
    );
    let days = HistoryAtlas::days(
        std::slice::from_ref(&read),
        &[],
        DateInterval::new(start, end),
        zone,
    );
    assert_eq!(days.len(), 1);
    assert_close(days[0].credited_seconds(), 7_200.0, 0.001);
    assert!(
        HistoryAtlas::slices(&[read], &[], DateInterval::with_duration(end, 86_400.0)).is_empty()
    );
}

#[test]
fn merge_identity_matches_session_grouping_and_exclusions_do_not_color_rings() {
    let start = iso("2026-09-26T08:00:00Z");
    let credit = auto("credit", "source-session", "source", start, 600.0);
    let manual = interval(
        "manual",
        "manual",
        "target",
        start.adding(1_200.0),
        start.adding(1_800.0),
        600.0,
        "UTC",
        ReadingMode::Manual,
    );
    let hidden = excluded(interval(
        "excluded",
        "excluded",
        "source",
        start.adding(3_600.0),
        start.adding(4_200.0),
        600.0,
        "UTC",
        ReadingMode::Manual,
    ));
    let merges = [merge("source", "target")];
    let intervals = [credit, manual, hidden];
    let period = DateInterval::with_duration(start, 86_400.0);
    let days = HistoryAtlas::days(&intervals, &merges, period, "UTC");
    assert_eq!(
        days[0]
            .books
            .iter()
            .map(|b| b.book_id.as_str())
            .collect::<Vec<_>>(),
        ["target"]
    );
    assert_eq!(days[0].credited_seconds(), 1_200.0);
    let groups = ReadingSessionGrouping::default_groups(&intervals, &merges);
    assert!(groups.iter().all(|g| g.book_id == days[0].books[0].book_id));
    assert_eq!(HistoryAtlas::slices(&intervals, &merges, period).len(), 3);
}

#[test]
fn historical_audio_uses_source_session_and_excludes_next_midnight() {
    let (start, midnight) = (iso("2026-09-26T23:00:00Z"), iso("2026-09-27T00:00:00Z"));
    let mut corrected = interval(
        "corrected",
        "corrected",
        "audio-edition",
        start,
        midnight.adding(3_600.0),
        7_200.0,
        "UTC",
        ReadingMode::Listening,
    );
    corrected.audio_session_id = Some("original".into());
    let group = ReadingSessionGroup {
        id: "g".into(),
        book_id: "linked-text".into(),
        start,
        end: corrected.end,
        intervals: vec![corrected],
        credited_seconds: 7_200.0,
    };
    let observations = [
        listened("audio-edition", start.adding(1_800.0), 1_800.0, "original"),
        listened("audio-edition", midnight, 3_600.0, "original"),
        listened("linked-text", start.adding(2_000.0), 8_000.0, "original"),
    ];
    assert_eq!(
        HistoryAtlas::audio_position(&group, &observations, DateInterval::new(start, midnight)),
        Some(audio(1_800.0))
    );
}

// MARK: - HistoryAtlasPresentationTests

fn source_with(
    intervals: Vec<ReadingInterval>,
    events: Vec<AuditEvent>,
    observations: Vec<ProgressObservation>,
    merges: Vec<BookMerge>,
    books: Vec<BookRecord>,
    breaks: &[&str],
) -> HistoryAtlasSource {
    let finished = BookHistory::completed_books(&books, &events);
    let evidence = PageStatistics::snapshot(&events, &intervals, &merges);
    let breaks: HashSet<String> = breaks.iter().map(|s| s.to_string()).collect();
    HistoryAtlasSource::new(
        &books,
        intervals,
        events,
        observations,
        merges,
        finished,
        evidence,
        &breaks,
    )
}

fn source(intervals: Vec<ReadingInterval>, events: Vec<AuditEvent>) -> HistoryAtlasSource {
    source_with(
        intervals,
        events,
        vec![],
        vec![],
        vec![book("b", "Book")],
        &[],
    )
}

fn slot(id: &str, start: SwiftDate) -> ReadingInterval {
    auto(id, "s", "b", start, 600.0)
}

fn page_event(interval: &ReadingInterval, from: i64, to: i64) -> AuditEvent {
    page_turn(
        &new_id(),
        interval.end,
        &interval.book_id,
        &interval.session_id,
        evidence(from, to, 1, "fixture"),
    )
}

fn period(
    input: &HistoryAtlasSource,
    navigation: &CalendarNavigation,
    now: SwiftDate,
) -> HistoryAtlasPeriod {
    HistoryAtlasPeriod::new(input, navigation, now, LOCALE)
}

#[test]
fn all_scales_match_legacy_clipping_across_dst_and_merges() {
    let start = iso("2026-03-08T07:30:00Z");
    let mut cross = auto("cross", "s", "source", start, 10_800.0);
    cross.duration = 5_400.0;
    let later = slot("later", iso("2026-03-09T08:00:00Z"));
    let hidden = excluded(slot("excluded", start.adding(600.0)));
    let input = source_with(
        vec![cross, later, hidden],
        vec![],
        vec![],
        vec![merge("source", "b")],
        vec![book("b", "Book")],
        &[],
    );
    for scale in CalendarScale::ALL {
        let navigation = CalendarNavigation::new("America/Los_Angeles", start, scale);
        let prepared = period(&input, &navigation, SwiftDate::now());
        let reference = HistoryAtlas::days(
            &input.intervals,
            &input.merges,
            navigation.period(),
            navigation.timezone_id(),
        );
        assert_eq!(prepared.days, reference);
        assert_eq!(
            prepared.slices,
            HistoryAtlas::slices(&input.intervals, &input.merges, navigation.period())
        );
        assert_eq!(
            prepared.credited_seconds,
            prepared
                .days
                .iter()
                .fold(0.0, |t, d| t + d.credited_seconds())
        );
    }
}

#[test]
fn qualified_pages_keep_global_coverage_half_open_end_and_excluded_barriers() {
    let first = slot("first", iso("2026-09-25T12:00:00Z"));
    let repeat_read = slot("repeat", iso("2026-09-26T12:00:00Z"));
    let novel = slot("novel", repeat_read.end.adding(20.0));
    let hidden = excluded(slot("excluded", novel.end.adding(20.0)));
    let midnight = slot("midnight", iso("2026-09-26T23:50:00Z"));
    let events = vec![
        page_event(&first, 1, 4),
        page_event(&repeat_read, 1, 4),
        page_event(&novel, 4, 6),
        page_event(&hidden, 6, 9),
        page_event(&midnight, 9, 11),
    ];
    let input = source(
        vec![first, repeat_read.clone(), novel, hidden, midnight],
        events,
    );
    let navigation = CalendarNavigation::new("UTC", repeat_read.start, CalendarScale::Day);
    let prepared = period(&input, &navigation, SwiftDate::now());
    assert_eq!(prepared.pages, 2);
    let day = navigation.period();
    assert_eq!(
        prepared.pages,
        input
            .page_evidence
            .pages(PageFilter::between(day.start, day.end()), false)
    );
    assert_eq!(
        prepared.days_by_key["2026-09-26"].pages_by_book.get("b"),
        Some(&2)
    );
    assert_eq!(prepared.sessions.iter().map(|s| s.pages).sum::<i64>(), 2);
    assert_eq!(prepared.active_days, 1);
    assert_eq!(
        prepared
            .slices
            .iter()
            .filter(|s| s.interval.disposition == IntervalDisposition::Excluded)
            .count(),
        1
    );
}

#[test]
fn day_sessions_preserve_explicit_splits_and_manual_pages() {
    let first = slot("first", iso("2026-09-26T12:00:00Z"));
    let second = slot("second", first.end);
    let mut correction = adjustment(&new_id(), first.end, "b", "s", 7, first.end);
    correction.page_adjustment.as_mut().unwrap().reason = "Synthetic".into();
    let input = source_with(
        vec![first.clone(), second],
        vec![correction],
        vec![],
        vec![],
        vec![book("b", "Book")],
        &["second"],
    );
    let navigation = CalendarNavigation::new("UTC", first.start, CalendarScale::Day);
    let prepared = period(&input, &navigation, SwiftDate::now());
    assert_eq!(prepared.sessions.len(), 2);
    assert_eq!(
        prepared
            .sessions
            .iter()
            .map(|s| s.manual_pages)
            .collect::<Vec<_>>(),
        [7, 0]
    );
    let day = navigation.period();
    for session in &prepared.sessions {
        let filter = PageFilter {
            book_id: Some(&session.session.book_id),
            ..PageFilter::between(day.start, day.end())
        };
        assert_eq!(
            session.manual_pages,
            PageStatistics::manual_pages(&input.events, &session.session.intervals, &[], filter)
        );
    }
    let display = &prepared.display_slices_by_book["b"];
    assert_eq!(display.len(), 1);
    assert_eq!(display[0].seconds, 1_200.0);
}

#[test]
fn month_historical_audio_uses_original_edition_and_session_after_correction() {
    let (start, midnight) = (iso("2026-09-26T23:00:00Z"), iso("2026-09-27T00:00:00Z"));
    let mut corrected = interval(
        "corrected",
        "split",
        "audio",
        start,
        midnight.adding(3_600.0),
        7_200.0,
        "UTC",
        ReadingMode::Listening,
    );
    corrected.audio_session_id = Some("original".into());
    let observations = vec![
        listened("audio", start.adding(1_800.0), 1_800.0, "original"),
        listened("audio", midnight, 3_600.0, "original"),
        listened("b", start.adding(2_000.0), 9_000.0, "original"),
    ];
    let input = source_with(
        vec![corrected],
        vec![],
        observations,
        vec![merge("audio", "b")],
        vec![book("b", "Book")],
        &[],
    );
    let prepared = period(
        &input,
        &CalendarNavigation::new("UTC", start, CalendarScale::Month),
        SwiftDate::now(),
    );
    assert_eq!(
        prepared.days_by_key["2026-09-26"]
            .positions_by_book
            .get("b"),
        Some(&audio(1_800.0))
    );
    assert_eq!(
        prepared.days_by_key["2026-09-27"]
            .positions_by_book
            .get("b")
            .map(|p| p.position_seconds),
        Some(3_600.0)
    );
}

#[test]
fn year_rows_keep_dst_widths_recorded_days_completion_only_books_and_targets() {
    let start = iso("2026-11-01T07:00:00Z");
    let credited = slot("credit", start);
    let credited = ReadingInterval {
        end: start.adding(90_000.0),
        duration: 90_000.0,
        ..credited
    };
    let later = slot("later", start.adding(90_000.0));
    let finish = iso("2026-11-04T12:00:00Z");
    let mut done = event(
        &new_id(),
        finish,
        "bookCompleted",
        Some("done"),
        None,
        "Synthetic",
    );
    done.completion = Some(BookCompletionEvidence {
        started_at: None,
        finished_at: Some(finish),
        source: "manual".into(),
        imported: false,
    });
    let input = source_with(
        vec![credited, later],
        vec![done],
        vec![],
        vec![],
        vec![book("b", "Book"), book("done", "Done")],
        &[],
    );
    let navigation = CalendarNavigation::new("America/Los_Angeles", start, CalendarScale::Year);
    let prepared = period(&input, &navigation, finish);
    assert_eq!(
        prepared
            .year_rows
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["b", "done"]
    );
    let row = &prepared.year_rows[0];
    assert_eq!(row.activity.len(), 2);
    assert_close(
        (row.activity[0].end - row.activity[0].start) * navigation.period().duration,
        90_000.0,
        0.001,
    );
    assert_eq!(row.target, start.adding(90_000.0));
    assert_eq!(row.recorded_dates, [start.adding(90_000.0), start]);
    assert_eq!(prepared.year_rows[1].finishes.len(), 1);
    assert_eq!(
        prepared.year_rows[1].target,
        navigation.calendar().start_of_day(finish)
    );
    assert_eq!(
        prepared.year_rows[1].recorded_dates,
        [navigation.calendar().start_of_day(finish)]
    );
    assert_eq!(prepared.month_positions.len(), 12);
}

#[test]
fn cache_bounds_and_invalidation_by_revision_timezone_scale_period_and_day() {
    let input = source(vec![], vec![]);
    let now = iso("2026-09-26T12:00:00Z");
    let mut cache = HistoryAtlasCache::new(2);
    let mut navigation = CalendarNavigation::new("UTC", now, CalendarScale::Day);
    let ready = || false;
    let first = cache
        .presentation(&input, &navigation, now, LOCALE, ready)
        .unwrap();
    let warm = cache
        .presentation(&input, &navigation, now, LOCALE, ready)
        .unwrap();
    assert_eq!(first.key, warm.key);
    navigation.move_by(-1);
    cache
        .presentation(&input, &navigation, now, LOCALE, ready)
        .unwrap();
    navigation.set_scale(CalendarScale::Month);
    cache
        .presentation(&input, &navigation, now, LOCALE, ready)
        .unwrap();
    assert_eq!(cache.count(), 2);
    navigation.set_timezone_id("America/Los_Angeles");
    let changed_zone = cache
        .presentation(&input, &navigation, now, LOCALE, ready)
        .unwrap();
    assert_ne!(changed_zone.key, warm.key);
    let fresh = source(vec![], vec![]);
    let new_revision = cache
        .presentation(&fresh, &navigation, now, LOCALE, ready)
        .unwrap();
    assert_eq!(cache.count(), 1);
    assert_ne!(new_revision.key.revision, first.key.revision);
    assert_ne!(
        HistoryAtlasKey::new(&input, &navigation, now, LOCALE),
        HistoryAtlasKey::new(&input, &navigation, now.adding(86_400.0), LOCALE)
    );
}

#[test]
fn year_navigation_dates_deduplicate_evidence_and_exclude_future_days() {
    let first = slot("first", iso("2026-09-25T12:00:00Z"));
    let future = slot("future", iso("2026-09-27T12:00:00Z"));
    let mut done = event(
        &new_id(),
        first.end,
        "bookCompleted",
        Some("b"),
        None,
        "Synthetic",
    );
    done.completion = Some(BookCompletionEvidence {
        started_at: None,
        finished_at: Some(first.end),
        source: "manual".into(),
        imported: false,
    });
    let input = source(
        vec![first.clone(), future],
        vec![page_event(&first, 1, 4), done],
    );
    let navigation = CalendarNavigation::new("UTC", first.start, CalendarScale::Year);
    let prepared = period(&input, &navigation, iso("2026-09-26T12:00:00Z"));
    assert_eq!(
        prepared.year_rows.first().map(|r| r.recorded_dates.clone()),
        Some(vec![iso("2026-09-25T00:00:00Z")])
    );
}

#[test]
fn cancelled_request_never_populates_cache() {
    let input = source(vec![], vec![]);
    let mut cache = HistoryAtlasCache::default();
    let navigation = CalendarNavigation::new("UTC", SwiftDate::now(), CalendarScale::Month);
    assert!(cache
        .presentation(&input, &navigation, SwiftDate::now(), LOCALE, || true)
        .is_err());
    assert_eq!(cache.count(), 0);
}

#[test]
fn revision_replacement_cannot_retain_deleted_page_totals() {
    let first = slot("first", iso("2026-09-26T12:00:00Z"));
    let input = source(vec![first.clone()], vec![page_event(&first, 1, 6)]);
    let navigation = CalendarNavigation::new("UTC", first.start, CalendarScale::Month);
    let mut cache = HistoryAtlasCache::default();
    let before = cache
        .presentation(&input, &navigation, SwiftDate::now(), LOCALE, || false)
        .unwrap();
    assert_eq!(before.pages, 5);
    let after = cache
        .presentation(
            &source(vec![], vec![]),
            &navigation,
            SwiftDate::now(),
            LOCALE,
            || false,
        )
        .unwrap();
    assert_eq!(after.pages, 0);
    assert_eq!(after.credited_seconds, 0.0);
    assert!(after.credited_book_ids.is_empty());
}

#[test]
fn every_scale_includes_page_only_days_without_inventing_recorded_time() {
    let mut first = slot("first", iso("2026-09-26T12:00:00Z"));
    first.duration = 0.0;
    let input = source(vec![first.clone()], vec![page_event(&first, 1, 6)]);
    let navigation = CalendarNavigation::new("UTC", first.start, CalendarScale::Month);
    let prepared = period(&input, &navigation, SwiftDate::now());
    assert_eq!(prepared.credited_seconds, 0.0);
    assert_eq!(prepared.active_days, 1);
    assert_eq!(prepared.days_by_key["2026-09-26"].book_ids, ["b"]);
    assert_eq!(
        prepared.days_by_key["2026-09-26"].pages_by_book.get("b"),
        Some(&5)
    );
    for scale in CalendarScale::ALL {
        let prepared = period(
            &input,
            &CalendarNavigation::new("UTC", first.start, scale),
            SwiftDate::now(),
        );
        assert_eq!(prepared.pages, 5);
        assert_eq!(prepared.credited_seconds, 0.0);
        assert_eq!(
            prepared.seconds_by_book.get("b").copied().unwrap_or(0.0),
            0.0
        );
        assert_eq!(prepared.credited_book_ids, ["b"]);
        if scale == CalendarScale::Day {
            assert_eq!(prepared.day_book_ids, ["b"]);
        }
        if scale == CalendarScale::Year {
            let row = &prepared.year_rows[0];
            assert_eq!(prepared.year_rows.len(), 1);
            assert_eq!(row.id, "b");
            assert_eq!(row.pages, 5);
            assert_eq!(row.credited_seconds, 0.0);
            assert_eq!(row.activity.len(), 1);
            assert_eq!(row.recorded_dates, [iso("2026-09-26T00:00:00Z")]);
            assert_eq!(row.target, iso("2026-09-26T00:00:00Z"));
        }
    }
}

#[test]
fn latest_request_wins_including_return_to_earlier_selection() {
    let mut gate = HistoryAtlasRequestGate::new();
    let (day, year, returned_day) = (gate.begin(), gate.begin(), gate.begin());
    assert!(!gate.accepts(day));
    assert!(!gate.accepts(year));
    assert!(gate.accepts(returned_day));
}
