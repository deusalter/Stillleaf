//! `PageTurnTests.swift`, `ManualPageStatisticsTests.swift`, `PageIntervalIndexTests.swift` and
//! `PageCacheTests.swift`.
mod common;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{PageFilter, PageStatistics, PageTurnTracker, ReaderPagePosition};

const T0: f64 = 1_700_000_000.0;

fn position(page: i64, visible: i64, layout: &str) -> ReaderPagePosition {
    ReaderPagePosition::new(page, visible, layout)
}

/// The Swift tests' `turn(id:date:book:session:from:to:visible:)`, laid out per pane count.
fn turn(
    id: &str,
    date: SwiftDate,
    book: &str,
    session: &str,
    from: i64,
    to: i64,
    visible: i64,
) -> AuditEvent {
    page_turn(
        id,
        date,
        book,
        session,
        evidence(from, to, visible, &format!("layout-{visible}")),
    )
}

// MARK: - PageTurnTracker

#[test]
fn tracker_counts_only_short_consecutive_forward_transitions() {
    let start = unix(T0);
    let mut tracker = PageTurnTracker::default();
    let mut observe = |session: &str, book: &str, p: ReaderPagePosition, second: f64| {
        tracker.observe(book, session, &p, start.adding(second), 100.0 + second)
    };
    assert_eq!(
        observe("session", "book", position(10, 1, "one-up"), 0.0),
        None
    );
    assert_eq!(
        observe("session", "book", position(11, 1, "one-up"), 1.0).map(|e| e.pages_read),
        Some(1)
    );
    assert_eq!(
        observe("session", "book", position(11, 1, "one-up"), 2.0),
        None
    );
    assert_eq!(
        observe("session", "book", position(20, 1, "one-up"), 3.0),
        None
    );
    assert_eq!(
        observe("session", "book", position(21, 1, "one-up"), 4.0).map(|e| e.pages_read),
        Some(1)
    );
    assert_eq!(
        observe("session", "book", position(9, 1, "one-up"), 5.0),
        None
    );
    assert_eq!(
        observe("session", "book", position(10, 1, "one-up"), 6.0).map(|e| e.pages_read),
        Some(1)
    );

    assert_eq!(
        observe("session", "book", position(20, 2, "two-up"), 7.0),
        None
    );
    let spread = observe("session", "book", position(22, 2, "two-up"), 8.0);
    assert_eq!(spread, Some(evidence(20, 22, 2, "two-up")));
    assert_eq!(
        observe("session", "book", position(24, 1, "two-up"), 9.0).map(|e| e.pages_read),
        Some(2)
    );
    assert_eq!(
        observe("other", "book", position(25, 1, "one-up"), 10.0),
        None
    );
    assert_eq!(
        observe("other", "other", position(26, 1, "one-up"), 11.0),
        None
    );
}

#[test]
fn tracker_counts_across_accessibility_pane_count_churn() {
    let start = unix(T0);
    let mut tracker = PageTurnTracker::default();
    let samples = (340..=345).zip([1, 2, 1, 2, 1, 2]);
    let found: Vec<i64> = samples
        .enumerate()
        .filter_map(|(index, (page, visible))| {
            tracker.observe(
                "book",
                "session",
                &position(page, visible, "stable-viewport").with_total(Some(701)),
                start.adding(index as f64),
                100.0 + index as f64,
            )
        })
        .map(|e| e.pages_read)
        .collect();
    assert_eq!(found, [1, 1, 1, 1, 1]);
    assert_eq!(found.iter().sum::<i64>(), 5);

    let mut sample = |page: i64, visible: i64, total: i64, second: f64| {
        tracker.observe(
            "book",
            "session",
            &position(page, visible, "resized").with_total(Some(total)),
            start.adding(second),
            100.0 + second,
        )
    };
    assert_eq!(sample(346, 1, 701, 6.0), None);
    assert_eq!(sample(347, 2, 702, 7.0), None);
    assert_eq!(sample(348, 1, 702, 8.0).map(|e| e.pages_read), Some(1));
}

#[test]
fn pane_expansion_does_not_alone_widen_short_gap_burst_capacity() {
    let start = unix(T0);
    let mut tracker = PageTurnTracker::default();
    assert_eq!(
        tracker.observe(
            "book",
            "session",
            &position(10, 1, "stable-viewport"),
            start,
            100.0
        ),
        None
    );
    assert_eq!(
        tracker.observe(
            "book",
            "session",
            &position(12, 2, "stable-viewport"),
            start.adding(0.25),
            100.25
        ),
        None
    );
    assert_eq!(
        tracker
            .observe(
                "book",
                "session",
                &position(14, 2, "stable-viewport"),
                start.adding(0.5),
                100.5
            )
            .map(|e| e.pages_read),
        Some(2)
    );
}

#[test]
fn tracker_counts_bounded_bursts_between_polls() {
    let start = unix(T0);
    let mut one_up = PageTurnTracker::default();
    let found: Vec<i64> = [56, 57, 60, 61, 64, 65]
        .iter()
        .enumerate()
        .filter_map(|(i, page)| {
            one_up.observe(
                "book",
                "one-up",
                &position(*page, 1, "portrait"),
                start.adding(i as f64),
                100.0 + i as f64,
            )
        })
        .map(|e| e.pages_read)
        .collect();
    assert_eq!(found, [1, 3, 1, 3, 1]);
    assert_eq!(found.iter().sum::<i64>(), 9);

    let mut two_up = PageTurnTracker::default();
    let found: Vec<i64> = [56, 58, 62, 64, 68]
        .iter()
        .enumerate()
        .filter_map(|(i, page)| {
            two_up.observe(
                "book",
                "two-up",
                &position(*page, 2, "spread"),
                start.adding(i as f64),
                200.0 + i as f64,
            )
        })
        .map(|e| e.pages_read)
        .collect();
    assert_eq!(found, [2, 4, 2, 4]);
    assert_eq!(found.iter().sum::<i64>(), 12);
}

#[test]
fn tracker_caps_bursts_by_elapsed_time_and_hard_maximum() {
    let start = unix(T0);
    let mut tracker = PageTurnTracker::default();
    let mut sample = |page: i64, seconds: f64| {
        tracker
            .observe(
                "book",
                "session",
                &position(page, 1, "layout"),
                start.adding(seconds),
                100.0 + seconds,
            )
            .map(|e| e.pages_read)
    };
    assert_eq!(sample(10, 0.0), None);
    assert_eq!(sample(13, 0.5), None); // At most two one-page navigations fit this sample gap.
    assert_eq!(sample(14, 0.75), Some(1));
    assert_eq!(sample(19, 2.25), Some(5));
    assert_eq!(sample(28, 4.25), None); // The hard cap rejects even a rate-plausible jump.
    assert_eq!(sample(29, 4.5), Some(1));
}

#[test]
fn tracker_carries_known_total_across_missing_footer_total_and_rejects_changed_total() {
    let start = unix(T0);
    let mut tracker = PageTurnTracker::default();
    let mut sample = |page: i64, total: Option<i64>, second: f64, layout: &str, panes: i64| {
        tracker
            .observe(
                "book",
                "session",
                &position(page, panes, layout).with_total(total),
                start.adding(second),
                100.0 + second,
            )
            .map(|e| e.pages_read)
    };
    assert_eq!(sample(69, Some(701), 0.0, "layout", 1), None);
    assert_eq!(sample(70, None, 1.0, "layout", 2), Some(1));
    assert_eq!(sample(71, Some(701), 2.0, "layout", 1), Some(1));
    assert_eq!(sample(72, Some(702), 3.0, "layout", 1), None);
    assert_eq!(sample(73, None, 4.0, "layout", 1), Some(1));
    assert_eq!(sample(74, Some(701), 5.0, "layout", 1), None);
    assert_eq!(sample(75, Some(701), 6.0, "resized", 1), None);
    assert_eq!(sample(76, Some(701), 7.0, "resized", 1), Some(1));
    assert_eq!(sample(702, None, 8.0, "resized", 1), None);

    let mut after_gap = PageTurnTracker::default();
    assert_eq!(
        after_gap.observe(
            "book",
            "session",
            &position(100, 1, "layout").with_total(Some(100)),
            start,
            200.0
        ),
        None
    );
    assert_eq!(
        after_gap.observe(
            "book",
            "session",
            &position(101, 1, "layout"),
            start.adding(6.0),
            206.0
        ),
        None
    );
    assert_eq!(
        after_gap
            .observe(
                "book",
                "session",
                &position(102, 1, "layout"),
                start.adding(7.0),
                207.0
            )
            .map(|e| e.pages_read),
        Some(1)
    );

    let mut newly_known = PageTurnTracker::default();
    assert_eq!(
        newly_known.observe("book", "session", &position(10, 1, "layout"), start, 300.0),
        None
    );
    assert_eq!(
        newly_known.observe(
            "book",
            "session",
            &position(11, 1, "layout").with_total(Some(100)),
            start.adding(1.0),
            301.0
        ),
        None
    );
    assert_eq!(
        newly_known
            .observe(
                "book",
                "session",
                &position(12, 1, "layout"),
                start.adding(2.0),
                302.0
            )
            .map(|e| e.pages_read),
        Some(1)
    );
}

#[test]
fn tracker_makes_gaps_invalid_samples_and_clock_changes_new_baselines() {
    let start = unix(T0);
    let mut tracker = PageTurnTracker::new(50.0);
    assert_eq!(tracker.maximum_gap(), 5.0);
    let mut observe = |page: i64, second: f64, uptime: f64| {
        tracker
            .observe(
                "book",
                "s",
                &position(page, 1, "layout"),
                start.adding(second),
                uptime,
            )
            .map(|e| e.pages_read)
    };
    assert_eq!(observe(1, 0.0, 1.0), None);
    assert_eq!(observe(2, 6.0, 7.0), None);
    assert_eq!(observe(3, 7.0, 8.0), Some(1));
    assert_eq!(observe(0, 8.0, 9.0), None);
    assert_eq!(observe(4, 9.0, 10.0), None);
    assert_eq!(observe(5, -20.0, 11.0), None);
    assert_eq!(observe(6, -19.0, 12.0), Some(1));
    tracker.reset();
    assert_eq!(
        tracker.observe(
            "book",
            "s",
            &position(7, 1, "layout"),
            start.adding(12.0),
            13.0
        ),
        None
    );
}

// MARK: - Store-backed evidence

#[test]
fn store_persists_valid_typed_evidence_and_rejects_fabricated_counts() {
    let (directory, mut store) = make_store();
    let record = book("book", "Synthetic");
    store.save_book(&record).unwrap();
    let start = unix(T0);
    let kept = auto("interval", "session", &record.id, start, 5.0);
    store.append_interval(&kept).unwrap();
    let valid = page_turn(
        "turn",
        kept.end,
        &record.id,
        "session",
        evidence(10, 13, 1, "one-up"),
    );
    store.append_event(&valid).unwrap();
    let stored = |store: &mut ReadingStore, id: &str| {
        store
            .archive()
            .unwrap()
            .events
            .into_iter()
            .find(|e| e.id == id)
            .and_then(|e| e.page_turn)
    };
    assert_eq!(stored(&mut store, "turn"), valid.page_turn);

    let mut fabricated = evidence(1, 500, 1, "one-up");
    fabricated.pages_read = 499;
    assert!(store
        .append_event(&page_turn(
            "fabricated",
            kept.end,
            &record.id,
            "session",
            fabricated
        ))
        .is_err());
    assert!(store
        .append_event(&event(
            "missing",
            SwiftDate::now(),
            "pageTurn",
            Some("book"),
            Some("session"),
            "missing"
        ))
        .is_err());
    assert!(store
        .append_event(&page_turn(
            "orphan",
            SwiftDate::now(),
            "book",
            "unknown",
            evidence(1, 2, 1, "one-up")
        ))
        .is_err());
    let manual = interval(
        "manual",
        "manual",
        &record.id,
        start.adding(10.0),
        start.adding(15.0),
        5.0,
        "UTC",
        ReadingMode::Manual,
    );
    store.append_interval(&manual).unwrap();
    assert!(store
        .append_event(&turn(
            "manual-turn",
            manual.end,
            "book",
            "manual",
            20,
            21,
            1
        ))
        .is_err());
    assert!(store
        .append_event(&turn(
            "mid-interval",
            start.adding(2.0),
            "book",
            "session",
            11,
            12,
            1
        ))
        .is_err());
    assert!(store
        .set_goal(&goal("2024-01-01", 20.0, Some(0.0), None))
        .is_err());

    let export = directory.path().join("history.json");
    store.export_json(&export).unwrap();
    let mut imported = ReadingStore::open(directory.path().join("imported.sqlite")).unwrap();
    imported.import_json(&export).unwrap();
    assert_eq!(stored(&mut imported, "turn"), valid.page_turn);

    let csv = directory.path().join("csv");
    store.export_csv(&csv).unwrap();
    let events_csv = std::fs::read_to_string(csv.join("events.csv")).unwrap();
    assert!(events_csv.contains("from_page,to_page,pages_read,visible_pages,layout_signature"));
    assert!(events_csv.contains("10,13,3,1,one-up"));

    store.delete_session("session").unwrap();
    assert!(!store
        .archive()
        .unwrap()
        .events
        .iter()
        .any(|e| e.id == "turn"));

    let second = auto("second", "second", &record.id, start.adding(20.0), 5.0);
    store.append_interval(&second).unwrap();
    store
        .append_event(&turn(
            "second-turn",
            second.end,
            "book",
            "second",
            20,
            21,
            1,
        ))
        .unwrap();
    store.delete_book("book").unwrap();
    assert!(!store
        .archive()
        .unwrap()
        .events
        .iter()
        .any(|e| e.page_turn.is_some()));
}

#[test]
fn statistics_use_effective_intervals_merges_and_half_open_dates() {
    let day = unix(1_704_067_200.0); // 2024-01-01 UTC
    let intervals = [
        auto("kept", "kept", "source", day, 10.0),
        auto("second", "second", "target", day.adding(20.0), 10.0),
        excluded(auto(
            "excluded",
            "excluded",
            "target",
            day.adding(40.0),
            10.0,
        )),
    ];
    let events = [
        turn("one", intervals[0].end, "source", "kept", 1, 2, 1),
        turn("two", intervals[1].end, "target", "second", 10, 12, 2),
        turn(
            "excluded",
            intervals[2].end,
            "target",
            "excluded",
            20,
            21,
            1,
        ),
        turn("outside", day.adding(15.0), "target", "kept", 2, 3, 1),
    ];
    let merges = [merge("source", "target")];
    let pages =
        |filter: PageFilter<'_>| PageStatistics::pages(&events, &intervals, &merges, filter);
    assert_eq!(pages(PageFilter::default()), 3);
    assert_eq!(pages(PageFilter::book("target")), 3);
    assert_eq!(pages(PageFilter::session("kept")), 1);
    assert_eq!(pages(PageFilter::between(day, intervals[1].end)), 1);
}

#[test]
fn boundary_event_does_not_survive_through_next_fragment_but_interior_correction_does() {
    let start = unix(1_704_067_200.0);
    let boundary = start.adding(10.0);
    let event = turn("boundary", boundary, "book", "session", 1, 2, 1);
    let excluded_source = excluded(auto("excluded-source", "session", "book", start, 10.0));
    let next = auto("next", "session", "book", boundary, 10.0);
    assert_eq!(
        PageStatistics::pages(
            std::slice::from_ref(&event),
            &[excluded_source, next],
            &[],
            PageFilter::default()
        ),
        0
    );
    let corrected = auto("corrected", "session", "book", start, 20.0);
    assert_eq!(
        PageStatistics::pages(&[event], &[corrected], &[], PageFilter::default()),
        1
    );
}

#[test]
fn daily_page_goals_do_not_backfill_legacy_history_and_produce_page_streak() {
    let first = unix(1_704_067_200.0);
    let second = first.adding(86_400.0);
    let third = second.adding(86_400.0);
    let intervals = [
        auto("s1", "s1", "book", first, 5.0),
        auto("s2", "s2", "book", second, 5.0),
        auto("s3", "s3", "book", third, 5.0),
    ];
    let events = [
        turn("e1", intervals[0].end, "book", "s1", 1, 2, 1),
        turn("e2", intervals[1].end, "book", "s2", 2, 4, 2),
        turn("e3", intervals[2].end, "book", "s3", 4, 6, 2),
    ];
    let goals = [
        goal("2024-01-01", 20.0, None, None),
        goal("2024-01-02", 20.0, Some(2.0), None),
    ];
    let daily = PageStatistics::daily(&events, &intervals, &goals, &[], "UTC", first, third);
    assert_eq!(daily.iter().map(|d| d.pages).collect::<Vec<_>>(), [1, 2, 2]);
    assert_eq!(daily[0].goal_pages, None);
    assert!(!daily[0].qualifies());
    assert!(daily[1].qualifies());
    assert!(daily[2].qualifies());
    let streak = PageStatistics::streak(&daily, "2024-01-03");
    assert_eq!(streak.current, 2);
    assert_eq!(streak.longest, 2);
    assert!(!streak.today_pending);
}

#[test]
fn pages_per_minute_uses_only_credited_time_and_evidence() {
    let start = unix(1_704_067_200.0);
    let intervals = [
        auto("credited-source", "credited", "source", start, 120.0),
        excluded(auto(
            "excluded-target",
            "excluded",
            "target",
            start.adding(120.0),
            60.0,
        )),
        auto("other", "other", "other", start.adding(180.0), 60.0),
        interval(
            "manual-target",
            "manual",
            "target",
            start.adding(240.0),
            start.adding(360.0),
            120.0,
            "UTC",
            ReadingMode::Manual,
        ),
    ];
    let events = [
        turn(
            "credited-one",
            start.adding(30.0),
            "source",
            "credited",
            1,
            2,
            1,
        ),
        turn(
            "credited-two",
            start.adding(60.0),
            "source",
            "credited",
            2,
            4,
            2,
        ),
        turn(
            "excluded",
            start.adding(150.0),
            "target",
            "excluded",
            4,
            6,
            2,
        ),
        turn("manual", start.adding(300.0), "target", "manual", 6, 8, 2),
    ];
    let merges = [merge("source", "target")];
    assert_eq!(
        PageStatistics::pages_per_minute(&events, &intervals, &merges, PageFilter::book("target")),
        Some(1.5)
    );
    assert_eq!(
        PageStatistics::pages_per_minute(
            &events,
            &intervals,
            &merges,
            PageFilter::session("credited")
        ),
        Some(1.5)
    );
    assert_eq!(
        PageStatistics::pages_per_minute(&events, &intervals, &merges, PageFilter::book("other")),
        None
    );
    assert_eq!(
        PageStatistics::pages_per_minute(&[], &[], &[], PageFilter::book("missing")),
        None
    );
}

#[test]
fn legacy_optional_fields_decode_as_nil() {
    let goal: GoalChange = serde_json::from_str(
        r#"{"id":"g","effectiveDay":"2024-01-01","minutes":20,"createdAt":1704067200000}"#,
    )
    .unwrap();
    assert_eq!(goal.pages, None);
    let event: AuditEvent =
        serde_json::from_str(r#"{"id":"e","date":1704067200000,"kind":"legacy","detail":"old"}"#)
            .unwrap();
    assert_eq!(event.page_turn, None);
    assert_eq!(event.completion, None);
    assert_eq!(event.rating, None);
}

#[test]
fn import_requires_each_page_event_to_close_its_session_interval() {
    let directory = tempfile::tempdir().unwrap();
    let start = unix(T0);
    let mut archive = HistoryArchive::new(SwiftDate::now());
    archive.books = vec![book("book", "Synthetic"), book("other", "Other")];
    archive.intervals = vec![
        auto("auto", "session", "book", start, 60.0),
        interval(
            "manual",
            "manual",
            "book",
            start.adding(120.0),
            start.adding(180.0),
            60.0,
            "UTC",
            ReadingMode::Manual,
        ),
    ];
    let mut counter = 0;
    let mut imports = |event: AuditEvent| -> bool {
        counter += 1;
        let mut candidate = archive.clone();
        candidate.events = vec![event];
        let path = directory.path().join(format!("{counter}.json"));
        std::fs::write(&path, stillleaf_core::codec::encode(&candidate).unwrap()).unwrap();
        let mut store =
            ReadingStore::open(directory.path().join(format!("{counter}.sqlite"))).unwrap();
        store.import_json(&path).is_ok()
    };
    let end = start.adding(60.0);
    assert!(imports(turn("closes", end, "book", "session", 1, 2, 1)));
    assert!(!imports(turn(
        "mid",
        start.adding(30.0),
        "book",
        "session",
        1,
        2,
        1
    )));
    assert!(!imports(turn("session", end, "book", "elsewhere", 1, 2, 1)));
    assert!(!imports(turn("book", end, "other", "session", 1, 2, 1)));
    assert!(
        !imports(turn(
            "manual-turn",
            start.adding(180.0),
            "book",
            "manual",
            1,
            2,
            1
        )),
        "a manual interval hosts page corrections, not observed turns"
    );
}

// MARK: - ManualPageStatisticsTests

#[test]
fn manual_correction_adds_to_totals_and_daily_pages_but_not_automatic_pace() {
    let zone = "America/Los_Angeles";
    let september17 = local(zone, 2026, 9, 17, 23, 55);
    let kept = interval(
        "kept",
        "kept",
        "source",
        september17.adding(600.0),
        september17.adding(660.0),
        60.0,
        zone,
        ReadingMode::Automatic,
    );
    let observed = turn("observed", kept.end, "source", "kept", 1, 4, 1);
    let correction = adjustment(
        "correction",
        kept.end,
        "source",
        "kept",
        7,
        kept.end.adding(86_400.0),
    );
    let merges = [merge("source", "target")];
    let events = [observed, correction];
    let intervals = std::slice::from_ref(&kept);

    assert_eq!(
        PageStatistics::pages(&events, intervals, &merges, PageFilter::default()),
        10
    );
    assert_eq!(
        PageStatistics::manual_pages(&events, intervals, &merges, PageFilter::book("target")),
        7
    );
    assert_eq!(
        PageStatistics::pages(&events, intervals, &merges, PageFilter::session("kept")),
        10
    );
    assert_eq!(
        PageStatistics::pages_per_minute(&events, intervals, &merges, PageFilter::book("target")),
        Some(3.0)
    );

    let goals = [goal("2026-09-17", 20.0, Some(10.0), None)];
    let daily = PageStatistics::daily(
        &events,
        intervals,
        &goals,
        &merges,
        zone,
        september17,
        kept.end,
    );
    assert_eq!(daily.iter().map(|d| d.pages).collect::<Vec<_>>(), [0, 10]);
    assert_eq!(daily.last().map(|d| d.day.as_str()), Some("2026-09-18"));
    assert_eq!(PageStatistics::streak(&daily, "2026-09-18").current, 1);
}

#[test]
fn manual_correction_requires_its_surviving_source_interval_and_honors_filters() {
    let start = unix(1_790_000_000.0);
    let kept = auto("kept", "kept", "source", start, 60.0);
    let excluded_interval = excluded(auto("excluded", "excluded", "source", kept.end, 60.0));
    let retained = adjustment("retained", kept.end, "source", "kept", 7, kept.end);
    let excluded_event = adjustment(
        "excluded",
        excluded_interval.end,
        "source",
        "excluded",
        9,
        excluded_interval.end,
    );
    let mut invalid = adjustment("invalid", kept.end, "source", "kept", 0, kept.end);
    invalid.page_adjustment.as_mut().unwrap().reason = "Correction".into();
    let merges = [merge("source", "target")];
    let events = [retained, excluded_event, invalid];
    let both = [kept.clone(), excluded_interval.clone()];

    assert_eq!(
        PageStatistics::pages(&events, &both, &merges, PageFilter::book("target")),
        7
    );
    let filter = PageFilter {
        session_id: Some("excluded"),
        ..PageFilter::book("target")
    };
    assert_eq!(PageStatistics::pages(&events, &both, &merges, filter), 0);
    assert_eq!(
        PageStatistics::pages(
            &events,
            &both,
            &merges,
            PageFilter::between(kept.end, kept.end.adding(1.0))
        ),
        7
    );
    assert_eq!(
        PageStatistics::pages(
            &events,
            &both,
            &merges,
            PageFilter::between(kept.start, kept.end)
        ),
        0
    );
    assert_eq!(
        PageStatistics::pages(
            &events,
            &[excluded_interval],
            &merges,
            PageFilter::default()
        ),
        0
    );
    assert_eq!(
        PageStatistics::pages(&events, &[], &merges, PageFilter::default()),
        0
    );
}

// MARK: - PageIntervalIndexTests

#[test]
fn indexed_membership_matches_linear_reference_across_corrections_and_merges() {
    let base = unix(T0);
    let intervals: Vec<ReadingInterval> = (0..400)
        .map(|index: i64| {
            let session = if index % 9 == 0 {
                "other"
            } else {
                "long-session"
            };
            let book = if index % 7 == 0 {
                "unrelated"
            } else if index % 3 == 0 {
                "alias"
            } else {
                "book"
            };
            let mut result = auto(
                &new_id(),
                session,
                book,
                base.adding((index * 10) as f64),
                8.0,
            );
            if index % 5 == 0 {
                result.disposition = IntervalDisposition::Excluded;
            }
            result
        })
        .collect();
    // Probe starts, ends, gaps and interiors in one long session, including aliased books.
    let events: Vec<AuditEvent> = (0..800)
        .map(|index: i64| {
            let date = base.adding((index * 5 + index % 4) as f64);
            let book = if index % 2 == 0 { "alias" } else { "book" };
            page_turn(
                &new_id(),
                date,
                book,
                "long-session",
                evidence(index + 1, index + 2, 1, "fixture"),
            )
        })
        .collect();
    let merges = [merge("alias", "book")];
    let resolve = |id: &str| {
        if id == "alias" {
            "book".to_owned()
        } else {
            id.to_owned()
        }
    };
    let expected = events
        .iter()
        .filter(|event| {
            intervals.iter().any(|interval| {
                interval.disposition != IntervalDisposition::Excluded
                    && Some(&interval.session_id) == event.session_id.as_ref()
                    && resolve(&interval.book_id) == resolve(event.book_id.as_deref().unwrap())
                    && event.date > interval.start
                    && event.date <= interval.end
            })
        })
        .count() as i64;
    assert!(expected > 0);
    let reversed: Vec<ReadingInterval> = intervals.iter().rev().cloned().collect();
    assert_eq!(
        PageStatistics::pages(&events, &reversed, &merges, PageFilter::default()),
        expected
    );
    assert_eq!(
        PageStatistics::pages(&events, &intervals, &merges, PageFilter::book("unrelated")),
        0
    );
}

#[test]
fn earlier_overlapping_interval_can_still_contain_event() {
    let base = unix(T0);
    let intervals: Vec<ReadingInterval> = [(0.0, 100.0), (20.0, 30.0), (50.0, 50.0)]
        .iter()
        .map(|(start, end)| {
            interval(
                &new_id(),
                "session",
                "book",
                base.adding(*start),
                base.adding(*end),
                end - start,
                "UTC",
                ReadingMode::Automatic,
            )
        })
        .collect();
    let events: Vec<AuditEvent> = [0.0, 40.0, 50.0, 100.0, 101.0]
        .iter()
        .enumerate()
        .map(|(index, seconds)| {
            let index = index as i64;
            page_turn(
                &new_id(),
                base.adding(*seconds),
                "book",
                "session",
                evidence(index + 1, index + 2, 1, "fixture"),
            )
        })
        .collect();
    assert_eq!(
        PageStatistics::pages(&events, &intervals, &[], PageFilter::default()),
        3
    );
}

// MARK: - PageCacheTests

#[test]
fn live_interval_cache_uses_durable_date_representation_at_page_boundary() {
    let (_directory, mut store) = make_store();
    let record = book("book", "Synthetic");
    store.save_book(&record).unwrap();
    store.effective_intervals().unwrap();

    let boundary = SwiftDate::from_unix(f64::from_bits(4_745_293_591_915_450_005));
    assert!(boundary.canonical() > boundary);

    let kept = interval(
        "interval",
        "session",
        &record.id,
        boundary.adding(-1.0),
        boundary,
        1.0,
        "UTC",
        ReadingMode::Automatic,
    );
    let checkpoint = event(
        "checkpoint",
        boundary,
        "trackingCheckpoint",
        Some("book"),
        Some("session"),
        "Synthetic checkpoint",
    );
    store.append_checkpoint(Some(&kept), &checkpoint).unwrap();
    store
        .append_event(&page_turn(
            "page",
            boundary,
            "book",
            "session",
            evidence(1, 2, 1, "layout"),
        ))
        .unwrap();

    let archive = store.archive().unwrap();
    let cached = store.effective_intervals().unwrap();
    assert_eq!(
        cached.first().map(|i| i.end),
        archive.intervals.first().map(|i| i.end)
    );
    assert_eq!(
        PageStatistics::pages(&archive.events, &cached, &[], PageFilter::default()),
        1
    );
}
