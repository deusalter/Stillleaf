//! The tracking-engine and statistics cases in `BooksCoreTests.swift`, and the statistics check in
//! `LegacyReadingHistoryTests.swift`.
mod common;

use std::collections::HashSet;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{ReadingStatistics, TrackingEngine, TrackingInput};

const T0: f64 = 1_700_000_000.0;

fn engine(store: &mut ReadingStore, checkpoint: f64) -> TrackingEngine {
    TrackingEngine::new(store, "UTC", checkpoint).unwrap()
}

fn input(date: SwiftDate, uptime: f64, book: &BookRecord) -> TrackingInput {
    TrackingInput::reading(date, uptime, book)
}

fn tick(
    engine: &mut TrackingEngine,
    store: &mut ReadingStore,
    book: &BookRecord,
    date: SwiftDate,
    uptime: f64,
    seconds: i64,
) {
    for second in 1..=seconds {
        let offset = second as f64;
        engine
            .process(store, &input(date.adding(offset), uptime + offset, book))
            .unwrap();
    }
}

fn sessions(intervals: &[ReadingInterval]) -> usize {
    intervals
        .iter()
        .map(|i| i.session_id.as_str())
        .collect::<HashSet<_>>()
        .len()
}

fn utc(year: i64, month: i64, day: i64, hour: i64) -> SwiftDate {
    local("UTC", year, month, day, hour, 0)
}

#[test]
fn pause_duration_is_excluded_while_session_can_resume() {
    let (_directory, mut store) = make_store();
    let mut engine = engine(&mut store, 15.0);
    let record = book("book", "Synthetic");
    let start = unix(T0);
    engine
        .process(&mut store, &input(start, 100.0, &record))
        .unwrap();
    tick(&mut engine, &mut store, &record, start, 100.0, 4);
    engine
        .process(
            &mut store,
            &TrackingInput::paused(start.adding(4.0), 104.0, PauseReason::Background),
        )
        .unwrap();
    assert_eq!(engine.snapshot().phase, TrackerPhase::Paused);
    assert_eq!(engine.snapshot().book.as_ref(), Some(&record));
    assert_eq!(engine.snapshot().mode, ReadingMode::Automatic);
    engine
        .process(&mut store, &input(start.adding(64.0), 164.0, &record))
        .unwrap();
    tick(
        &mut engine,
        &mut store,
        &record,
        start.adding(64.0),
        164.0,
        4,
    );
    engine
        .stop(&mut store, start.adding(68.0), 168.0, PauseReason::Stopped)
        .unwrap();

    let intervals = store.effective_intervals().unwrap();
    assert_close(sum_durations(&intervals), 8.0, 0.001);
    assert_eq!(sessions(&intervals), 1);
    assert!(!intervals
        .iter()
        .any(|i| i.start < start.adding(64.0) && i.end > start.adding(4.0)));
}

#[test]
fn continuous_reading_beyond_twenty_minutes_needs_no_activity_confirmation() {
    let (_directory, mut store) = make_store();
    let mut engine = engine(&mut store, 15.0);
    let record = book("book", "Synthetic");
    let start = unix(T0);
    engine
        .process(&mut store, &input(start, 100.0, &record))
        .unwrap();
    tick(&mut engine, &mut store, &record, start, 100.0, 1_800);
    assert_eq!(engine.snapshot().phase, TrackerPhase::Reading);
    assert_close(engine.snapshot().session_seconds, 1_800.0, 0.001);
    engine
        .stop(
            &mut store,
            start.adding(1_800.0),
            1_900.0,
            PauseReason::Stopped,
        )
        .unwrap();
    let intervals = store.effective_intervals().unwrap();
    assert!(intervals
        .iter()
        .all(|i| i.disposition == IntervalDisposition::Credited));
    assert_close(sum_durations(&intervals), 1_800.0, 0.001);
    assert_eq!(sessions(&intervals), 1);
}

#[test]
fn sampling_outage_starts_fresh_without_crediting_the_gap() {
    let (_directory, mut store) = make_store();
    let mut engine = engine(&mut store, 15.0);
    let record = book("book", "Synthetic");
    let start = unix(T0);
    for (offset, uptime) in [(0.0, 100.0), (1.0, 101.0), (61.0, 161.0), (62.0, 162.0)] {
        engine
            .process(&mut store, &input(start.adding(offset), uptime, &record))
            .unwrap();
    }
    engine
        .stop(&mut store, start.adding(62.0), 162.0, PauseReason::Stopped)
        .unwrap();
    let intervals = store.effective_intervals().unwrap();
    assert_close(sum_durations(&intervals), 2.0, 0.001);
    assert_eq!(sessions(&intervals), 2);
    assert!(!intervals
        .iter()
        .any(|i| i.start < start.adding(61.0) && i.end > start.adding(1.0)));
    let paused = store
        .archive()
        .unwrap()
        .events
        .into_iter()
        .filter(|e| e.kind == "trackingPaused")
        .collect::<Vec<_>>();
    assert!(paused[0]
        .detail
        .starts_with("reason=captureFailure;lastTrusted=1700000001.0"));
}

#[test]
fn crash_recovery_credits_only_durable_checkpoint_and_marks_unknown_tail() {
    let (_directory, mut store) = make_store();
    let record = book("book", "Synthetic");
    let start = unix(T0);
    {
        let mut first = engine(&mut store, 3.0);
        first
            .process(&mut store, &input(start, 50.0, &record))
            .unwrap();
        tick(&mut first, &mut store, &record, start, 50.0, 3);
    }
    let restarted = engine(&mut store, 3.0);
    assert_eq!(
        restarted.snapshot().pause_reason,
        Some(PauseReason::Recovery)
    );
    assert_close(
        sum_durations(&store.effective_intervals().unwrap()),
        3.0,
        0.001,
    );
    let archive = store.archive().unwrap();
    let recovery = archive
        .events
        .iter()
        .rev()
        .find(|e| e.kind == "trackingRecovery")
        .unwrap();
    assert!(recovery.detail.contains("unknown"));
}

#[test]
fn wall_clock_jump_does_not_create_reading_time() {
    let (_directory, mut store) = make_store();
    let mut engine = engine(&mut store, 15.0);
    let record = book("book", "Synthetic");
    let start = unix(T0);
    for (offset, uptime) in [
        (0.0, 100.0),
        (1.0, 101.0),
        (3_601.0, 102.0),
        (3_602.0, 103.0),
    ] {
        engine
            .process(&mut store, &input(start.adding(offset), uptime, &record))
            .unwrap();
    }
    engine
        .stop(
            &mut store,
            start.adding(3_602.0),
            103.0,
            PauseReason::Stopped,
        )
        .unwrap();
    assert_close(
        sum_durations(&store.effective_intervals().unwrap()),
        2.0,
        0.001,
    );
    let events = store.archive().unwrap().events;
    assert!(events
        .iter()
        .any(|e| e.detail.contains(PauseReason::ClockDiscontinuity.as_str())));
}

#[test]
fn backward_wall_clock_jump_pauses_until_durable_watermark_without_overlap() {
    let (_directory, mut store) = make_store();
    let record = book("book", "Synthetic");
    let start = unix(1_700_000_100.0);
    let mut engine = engine(&mut store, 15.0);
    engine
        .process(&mut store, &input(start, 100.0, &record))
        .unwrap();
    engine
        .process(&mut store, &input(start.adding(1.0), 101.0, &record))
        .unwrap();
    engine
        .process(&mut store, &input(start.adding(-50.0), 102.0, &record))
        .unwrap();
    assert_eq!(
        engine.snapshot().pause_reason,
        Some(PauseReason::ClockDiscontinuity)
    );
    engine
        .process(&mut store, &input(start.adding(0.5), 200.0, &record))
        .unwrap();
    assert_eq!(engine.snapshot().phase, TrackerPhase::Paused);
    engine
        .process(&mut store, &input(start.adding(1.0), 201.0, &record))
        .unwrap();
    engine
        .process(&mut store, &input(start.adding(2.0), 202.0, &record))
        .unwrap();
    engine
        .stop(&mut store, start.adding(2.0), 202.0, PauseReason::Stopped)
        .unwrap();
    assert_close(
        sum_durations(&store.effective_intervals().unwrap()),
        2.0,
        0.001,
    );
    let holds = store
        .archive()
        .unwrap()
        .events
        .into_iter()
        .filter(|e| e.kind == "trackingClockHold")
        .count();
    assert_eq!(holds, 1, "a held clock is reported once");

    let mut engine = TrackingEngine::new(&mut store, "UTC", 15.0).unwrap();
    engine
        .process(&mut store, &input(start, 300.0, &record))
        .unwrap();
    assert_eq!(
        engine.snapshot().pause_reason,
        Some(PauseReason::ClockDiscontinuity)
    );
}

#[test]
fn engine_rejects_unknown_zone_and_bad_checkpoint() {
    let (_directory, mut store) = make_store();
    assert!(TrackingEngine::new(&mut store, "Mars/Olympus_Mons", 15.0).is_err());
    assert!(TrackingEngine::new(&mut store, "UTC", 0.0).is_err());
    assert!(TrackingEngine::new(&mut store, "UTC", f64::INFINITY).is_err());
    let mut engine = TrackingEngine::new(&mut store, "UTC", 15.0).unwrap();
    engine.set_timezone_id("Mars/Olympus_Mons");
    assert_eq!(engine.timezone_id(), "UTC");
    engine.set_timezone_id("Europe/London");
    assert_eq!(engine.timezone_id(), "Europe/London");
}

#[test]
fn checkpoints_follow_the_cadence_and_carry_swift_details() {
    let (_directory, mut store) = make_store();
    let mut engine = engine(&mut store, 15.0);
    let record = book("book", "Synthetic");
    let start = unix(T0);
    engine
        .process(&mut store, &input(start, 100.0, &record))
        .unwrap();
    tick(&mut engine, &mut store, &record, start, 100.0, 31);
    let archive = store.archive().unwrap();
    let ends: Vec<f64> = archive
        .intervals
        .iter()
        .map(|i| i.end.since(start))
        .collect();
    assert_eq!(ends, [15.0, 30.0]);
    let started = archive
        .events
        .iter()
        .find(|e| e.kind == "trackingStarted")
        .unwrap();
    assert_eq!(
        started.detail,
        "book=book;mode=automatic;lastTrusted=1700000000.0;uptime=100.0"
    );
    // The checkpoint detail names the previous trusted sample, as Swift evaluates it before saving.
    let checkpoint = archive
        .events
        .iter()
        .find(|e| e.kind == "trackingCheckpoint")
        .unwrap();
    assert_eq!(
        checkpoint.detail,
        "book=book;mode=automatic;lastTrusted=1700000014.0;uptime=114.0"
    );
    assert_eq!(checkpoint.date, start.adding(15.0));
}

#[test]
fn calendar_splits_across_midnight_and_dst_by_absolute_elapsed_time() {
    let zone = "America/Los_Angeles";
    let start = local(zone, 2025, 3, 8, 23, 30);
    let end = local(zone, 2025, 3, 9, 3, 30);
    assert_close(end.since(start), 10_800.0, 0.001);
    let kept = interval(
        "s",
        "s",
        "b",
        start,
        end,
        10_800.0,
        zone,
        ReadingMode::Automatic,
    );
    let days = ReadingStatistics::daily(&[kept], &[], zone, start, end);
    assert_eq!(
        days.iter().map(|d| d.day.as_str()).collect::<Vec<_>>(),
        ["2025-03-08", "2025-03-09"]
    );
    assert_close(days[0].credited_seconds, 1_800.0, 0.001);
    assert_close(days[1].credited_seconds, 9_000.0, 0.001);
}

#[test]
fn goal_changes_do_not_rewrite_past_days_and_today_remains_pending() {
    let from = utc(2025, 1, 1, 0);
    let through = utc(2025, 1, 2, 23);
    let intervals = [
        interval(
            "one",
            "one",
            "b",
            from,
            from.adding(1_200.0),
            1_200.0,
            "UTC",
            ReadingMode::Automatic,
        ),
        interval(
            "two",
            "two",
            "b",
            utc(2025, 1, 2, 0),
            utc(2025, 1, 2, 0).adding(1_200.0),
            1_200.0,
            "UTC",
            ReadingMode::Manual,
        ),
    ];
    let goals = [goal("2025-01-02", 30.0, None, None)];
    let days = ReadingStatistics::daily(&intervals, &goals, "UTC", from, through);
    assert_eq!(
        days.iter().map(|d| d.goal_minutes).collect::<Vec<_>>(),
        [20.0, 30.0]
    );
    assert!(days[0].qualifies());
    assert!(!days[1].qualifies());
    assert_close(days[1].manual_seconds, 1_200.0, 0.001);
    let streak = ReadingStatistics::streak(&days, "2025-01-02");
    assert_eq!(streak.current, 1);
    assert_eq!(streak.longest, 1);
    assert!(streak.today_pending);
}

#[test]
fn unreliable_repeated_progress_is_stored_once_while_eligible_time_is_credited() {
    let (_directory, mut store) = make_store();
    let mut engine = engine(&mut store, 15.0);
    let record = book("book", "Synthetic");
    let start = unix(T0);
    for second in 0..=4 {
        let date = start.adding(second as f64);
        let mut observation = progress(&record.id, date, "catalog");
        observation.id = format!("p{second}");
        observation.page = Some(10);
        let sample = TrackingInput {
            progress: Some(observation),
            ..input(date, 1.0 + second as f64, &record)
        };
        engine.process(&mut store, &sample).unwrap();
    }
    engine
        .stop(&mut store, start.adding(4.0), 5.0, PauseReason::Stopped)
        .unwrap();
    assert_eq!(store.archive().unwrap().progress.len(), 1);
    let credited: Vec<ReadingInterval> = store
        .effective_intervals()
        .unwrap()
        .into_iter()
        .filter(|i| i.disposition == IntervalDisposition::Credited)
        .collect();
    assert_close(sum_durations(&credited), 4.0, 0.001);
}

#[test]
fn insertion_order_wins_when_wall_clock_moves_backward() {
    let (_directory, mut store) = make_store();
    let record = book("book", "Synthetic");
    store.save_book(&record).unwrap();
    let start = unix(T0);
    let manual = |id: &str, seconds: f64| {
        interval(
            id,
            "s",
            &record.id,
            start,
            start.adding(seconds),
            seconds,
            "UTC",
            ReadingMode::Manual,
        )
    };
    let (original, first, second) = (
        manual("original", 10.0),
        manual("first", 9.0),
        manual("second", 8.0),
    );
    store.append_interval(&original).unwrap();
    let correction =
        |id: &str, created: f64, from: &str, to: &ReadingInterval| IntervalCorrection {
            id: id.into(),
            created_at: start.adding(created),
            original_ids: vec![from.into()],
            replacements: vec![to.clone()],
            reason: "correction".into(),
        };
    store
        .correct(&correction("c1", 100.0, "original", &first))
        .unwrap();
    store
        .correct(&correction("c2", 50.0, "first", &second))
        .unwrap();
    assert_eq!(store.effective_intervals().unwrap(), [second]);

    let goals = [
        GoalChange {
            id: "g1".into(),
            created_at: start.adding(100.0),
            ..goal("2025-01-01", 20.0, None, None)
        },
        GoalChange {
            id: "g2".into(),
            created_at: start.adding(50.0),
            ..goal("2025-01-01", 35.0, None, None)
        },
    ];
    let day = utc(2025, 1, 1, 0);
    assert_eq!(
        ReadingStatistics::daily(&[], &goals, "UTC", day, day)
            .first()
            .map(|d| d.goal_minutes),
        Some(35.0)
    );

    let (_other, mut lifecycle) = make_store();
    lifecycle
        .append_event(&event(
            "start",
            start.adding(100.0),
            "trackingStarted",
            None,
            None,
            "",
        ))
        .unwrap();
    lifecycle
        .append_event(&event(
            "pause",
            start.adding(50.0),
            "trackingPaused",
            None,
            None,
            "",
        ))
        .unwrap();
    TrackingEngine::new(&mut lifecycle, "UTC", 15.0).unwrap();
    assert!(!lifecycle
        .archive()
        .unwrap()
        .events
        .iter()
        .any(|e| e.kind == "trackingRecovery"));
}

#[test]
fn legacy_import_preserves_durations_and_daily_statistics() {
    let start = unix(T0);
    let fragment = |id: &str, offset: f64, duration: f64, credited: bool| {
        let mut result = interval(
            id,
            "legacy-session",
            "book",
            start.adding(offset),
            start.adding(offset + duration),
            duration,
            "UTC",
            ReadingMode::Automatic,
        );
        if !credited {
            result.disposition = IntervalDisposition::Excluded;
        }
        result
    };
    let mut archive = HistoryArchive::new(start);
    archive.books = vec![BookRecord::new("book", "Legacy reading", "manual", start)];
    archive.intervals = vec![
        fragment("original", 0.0, 600.0, true),
        fragment("later", 600.0, 600.0, true),
        fragment("excluded", 1_200.0, 600.0, false),
    ];
    archive.corrections = vec![IntervalCorrection {
        id: "correction".into(),
        created_at: start,
        original_ids: vec!["original".into()],
        replacements: vec![
            fragment("replacement", 0.0, 300.0, true),
            fragment("excluded-replacement", 300.0, 300.0, false),
        ],
        reason: "Keep explicit exclusion".into(),
    }];
    let json = String::from_utf8(stillleaf_core::codec::encode(&archive).unwrap())
        .unwrap()
        .replace("\"credited\"", "\"uncertain\"");
    let (directory, mut store) = make_store();
    let path = directory.path().join("legacy.json");
    std::fs::write(&path, json).unwrap();
    store.import_json(&path).unwrap();
    let intervals = store.effective_intervals().unwrap();
    let total = |credited: bool| {
        let selected: Vec<ReadingInterval> = intervals
            .iter()
            .filter(|i| (i.disposition == IntervalDisposition::Credited) == credited)
            .cloned()
            .collect();
        sum_durations(&selected)
    };
    assert_eq!(total(true), 900.0);
    assert_eq!(total(false), 900.0);
    let days = ReadingStatistics::daily(&intervals, &[], "UTC", start, start);
    assert_eq!(days.first().map(|d| d.credited_seconds), Some(900.0));
}
