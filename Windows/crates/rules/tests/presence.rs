//! `ReadingPresencePolicyTests.swift`, `ReadingTrackingSourceTests.swift` and
//! `ReaderProgressDeliveryGateTests.swift`.
mod common;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{
    NativeReaderPosition, PageFilter, PageStatistics, ReaderProgressDeliveryGate,
    ReadingActivityEvidence, ReadingPresencePolicy, ReadingPresenceState, ReadingTrackingSource,
    TrackerSnapshot, TrackingEngine, TrackingInput,
};

use ReadingPresenceState::{Hidden, Paused, Reading};

fn fixture() -> BookRecord {
    book("fixture", "Synthetic Reading")
}

fn snapshot(phase: TrackerPhase, reason: Option<PauseReason>) -> TrackerSnapshot {
    TrackerSnapshot {
        book: Some(fixture()),
        phase,
        pause_reason: reason,
        ..TrackerSnapshot::default()
    }
}

fn reading() -> TrackerSnapshot {
    snapshot(TrackerPhase::Reading, None)
}

fn paused(reason: PauseReason) -> TrackerSnapshot {
    snapshot(TrackerPhase::Paused, Some(reason))
}

// MARK: - ReadingPresencePolicyTests

#[test]
fn background_remains_paused_until_exact_page_inactivity_boundary() {
    let book = fixture();
    let mut policy = ReadingPresencePolicy::default();
    policy.observe(&book.id, Some("page:52"), false, 100.0);
    assert_eq!(
        policy.state(&reading(), Some(&book), true, true, 101.0),
        Reading
    );
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            true,
            1299.99
        ),
        Paused
    );
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            true,
            1300.0
        ),
        Hidden
    );
    policy.observe(&book.id, Some("page:52"), true, 1301.0);
    assert_eq!(
        policy.state(&reading(), Some(&book), true, true, 1301.0),
        Hidden
    );
    policy.observe(&book.id, Some("page:54"), false, 1302.0);
    assert_eq!(
        policy.state(&reading(), Some(&book), true, true, 1302.0),
        Reading
    );
}

#[test]
fn closing_reader_hides_immediately_and_reopen_needs_fresh_activity() {
    let book = fixture();
    let mut policy = ReadingPresencePolicy::default();
    policy.observe(&book.id, Some("page:52"), false, 100.0);
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            true,
            101.0
        ),
        Paused
    );
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            false,
            102.0
        ),
        Hidden
    );
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            true,
            103.0
        ),
        Hidden
    );
    policy.observe(&book.id, Some("page:52"), false, 104.0);
    assert_eq!(
        policy.state(&reading(), Some(&book), true, true, 105.0),
        Reading
    );
}

#[test]
fn quitting_reader_while_reading_hides_immediately() {
    let book = fixture();
    let mut policy = ReadingPresencePolicy::default();
    policy.observe(&book.id, Some("page:1"), false, 1.0);
    assert_eq!(
        policy.state(&reading(), Some(&book), true, true, 2.0),
        Reading
    );
    assert_eq!(
        policy.state(&reading(), Some(&book), true, false, 3.0),
        Hidden
    );
    policy.observe(&book.id, None, true, 4.0);
    let manual = TrackerSnapshot {
        mode: ReadingMode::Manual,
        ..reading()
    };
    assert_eq!(policy.state(&manual, Some(&book), true, false, 5.0), Hidden);
}

#[test]
fn missing_page_sample_does_not_turn_pointer_motion_into_page_turn() {
    let book = fixture();
    let mut policy = ReadingPresencePolicy::new(20.0);
    policy.observe(&book.id, Some("page:1"), false, 1.0);
    policy.observe(&book.id, None, true, 20.0);
    assert_eq!(
        policy.state(
            &paused(PauseReason::NoReadingWindow),
            Some(&book),
            true,
            true,
            21.0
        ),
        Hidden
    );
}

#[test]
fn unsupported_reader_uses_only_verified_reading_activity_fallback() {
    let book = fixture();
    let mut policy = ReadingPresencePolicy::new(20.0);
    policy.observe(&book.id, None, false, 1.0);
    policy.observe(&book.id, None, true, 19.0);
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            true,
            38.0
        ),
        Paused
    );
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            true,
            39.0
        ),
        Hidden
    );
}

#[test]
fn privacy_stops_immediately_forget_the_card() {
    let book = fixture();
    for reason in [
        PauseReason::Disabled,
        PauseReason::Locked,
        PauseReason::DisplayAsleep,
        PauseReason::PermissionLost,
        PauseReason::ExcludedBook,
        PauseReason::Stopped,
        PauseReason::CaptureFailure,
        PauseReason::Recovery,
        PauseReason::ClockDiscontinuity,
    ] {
        let mut policy = ReadingPresencePolicy::default();
        policy.observe(&book.id, Some("1"), true, 1.0);
        assert_eq!(
            policy.state(&paused(reason), Some(&book), true, true, 2.0),
            Hidden
        );
        assert_eq!(
            policy.state(
                &paused(PauseReason::Background),
                Some(&book),
                true,
                true,
                3.0
            ),
            Hidden
        );
    }
    let mut policy = ReadingPresencePolicy::default();
    policy.observe(&book.id, Some("1"), true, 1.0);
    assert_eq!(
        policy.state(&reading(), Some(&book), false, true, 2.0),
        Hidden
    );
    assert_eq!(
        policy.state(&reading(), Some(&book), true, true, 3.0),
        Hidden
    );
    policy.observe(&book.id, Some("1"), true, 4.0);
    let mut excluded_book = book.clone();
    excluded_book.sharing_excluded = true;
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&excluded_book),
            true,
            true,
            5.0
        ),
        Hidden
    );
    assert_eq!(
        policy.state(
            &paused(PauseReason::Background),
            Some(&book),
            true,
            true,
            6.0
        ),
        Hidden
    );
    policy.observe(&book.id, Some("1"), false, 7.0);
    assert_eq!(
        policy.state(&reading(), Some(&book), true, true, 8.0),
        Reading
    );
}

#[test]
fn sharing_reset_cannot_change_independent_reading_evidence() {
    let book = fixture();
    let mut evidence = ReadingActivityEvidence::new();
    let mut presence = ReadingPresencePolicy::default();
    assert!(evidence.observe(&book.id, Some("1"), false));
    presence.observe(&book.id, Some("1"), false, 1.0);
    assert_eq!(
        presence.state(&reading(), Some(&book), false, true, 2.0),
        Hidden
    );
    assert!(!evidence.observe(&book.id, Some("1"), true));
    assert!(!evidence.observe(&book.id, None, true));
    assert!(evidence.observe(&book.id, Some("2"), false));
}

#[test]
fn switching_books_starts_new_window_and_clock_rollback_clears() {
    let book = fixture();
    let mut policy = ReadingPresencePolicy::new(20.0);
    policy.observe(&book.id, Some("1"), false, 100.0);
    let other = book_record("other", "Another Fixture");
    policy.observe(&other.id, Some("1"), false, 500.0);
    assert_eq!(
        policy.state(&reading(), Some(&other), true, true, 501.0),
        Reading
    );
    assert_eq!(
        policy.state(&reading(), Some(&other), true, true, 499.0),
        Hidden
    );
}

fn book_record(id: &str, title: &str) -> BookRecord {
    book(id, title)
}

// MARK: - ReadingTrackingSourceTests

fn source(manual: bool, native: bool, apple_books: bool, access: bool) -> ReadingTrackingSource {
    ReadingTrackingSource::resolve(manual, native, apple_books, access)
}

#[test]
fn permission_warnings_require_foreground_apple_books() {
    assert_eq!(
        source(false, false, false, false),
        ReadingTrackingSource::Idle
    );
    assert_eq!(
        source(false, false, false, true),
        ReadingTrackingSource::Idle
    );
    assert_eq!(
        source(false, false, true, false),
        ReadingTrackingSource::AppleBooksNeedsAccess
    );
    assert_eq!(
        source(false, false, true, true),
        ReadingTrackingSource::AppleBooks
    );
    // The native reader wins even if the external adapter reports foreground.
    for access in [false, true] {
        assert_eq!(
            source(false, true, true, access),
            ReadingTrackingSource::NativeReader
        );
        assert_eq!(
            source(true, false, true, access),
            ReadingTrackingSource::Manual
        );
    }
}

fn native_position(page: i64) -> NativeReaderPosition {
    let lower = (page - 1) * 200;
    serde_json::from_str(&format!(
        r#"{{"href":"one.xhtml","page":{page},"totalPages":10,"visiblePages":1,"bookOffset":{},"bookTotal":2000,"lower":{lower},"upper":{}}}"#,
        page * 200,
        lower + 200
    ))
    .unwrap()
}

#[test]
fn native_reading_persists_time_coverage_position_and_presence_with_denied_access() {
    // The same source selection, engine, durable evidence and presence policy the app uses, for
    // both permission states.
    for access in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        let mut store = ReadingStore::open(&path).unwrap();
        let mut engine = TrackingEngine::new(&mut store, "UTC", 15.0).unwrap();
        let record = BookRecord::new(
            "epub:fixture",
            "Native fixture",
            "stillleaf-epub",
            SwiftDate::now(),
        );
        let spine = vec!["one.xhtml".to_owned()];
        let start = unix(1_700_000_000.0);
        let mut presence = ReadingPresencePolicy::default();
        for second in 0..=4 {
            let uptime = 100.0 + second as f64;
            let route = source(false, true, false, access);
            assert_eq!(route, ReadingTrackingSource::NativeReader);
            let position = native_position(if second < 2 { 1 } else { 2 });
            let progress = position
                .observation(&record.id, &spine, start.adding(second as f64))
                .unwrap();
            let input = TrackingInput {
                progress: Some(progress.clone()),
                ..TrackingInput::reading(progress.observed_at, uptime, &record)
            };
            engine.process(&mut store, &input).unwrap();
            presence.observe(&record.id, None, true, uptime);
            assert_eq!(engine.snapshot().phase, TrackerPhase::Reading);
            assert_eq!(engine.snapshot().pause_reason, None);
            let open = route == ReadingTrackingSource::NativeReader;
            assert_eq!(
                presence.state(engine.snapshot(), Some(&record), true, open, uptime),
                Reading
            );
            if second == 1 || second == 3 {
                // Persist the active interval before appending coverage that refers to its session.
                engine
                    .checkpoint(&mut store, progress.observed_at, uptime)
                    .unwrap();
                let mut turn = event(
                    &new_id(),
                    progress.observed_at,
                    "pageTurn",
                    Some(&record.id),
                    engine.snapshot().session_id.as_deref(),
                    "Native sequential content traversal",
                );
                turn.page_turn = position.forward_coverage(&spine);
                store.append_event(&turn).unwrap();
            }
        }
        engine
            .stop(&mut store, start.adding(4.0), 104.0, PauseReason::Stopped)
            .unwrap();
        // A final background position is saved without crediting background time.
        let last = native_position(3)
            .observation(&record.id, &spine, start.adding(5.0))
            .unwrap();
        engine.record_position(&mut store, &last).unwrap();
        drop(store);
        let mut reopened = ReadingStore::open(&path).unwrap();
        let archive = reopened.archive().unwrap();
        let intervals = reopened.effective_intervals().unwrap();
        let credited: Vec<ReadingInterval> = intervals
            .iter()
            .filter(|i| i.disposition == IntervalDisposition::Credited)
            .cloned()
            .collect();
        assert_close(sum_durations(&credited), 4.0, 0.001);
        assert!(intervals.iter().all(|i| i.mode == ReadingMode::Automatic));
        assert_eq!(
            PageStatistics::pages(&archive.events, &intervals, &[], PageFilter::default()),
            2
        );
        assert_eq!(
            archive.progress.last().and_then(|p| p.location.as_deref()),
            Some("Chapter 1 of 1 · Page 3 of 10")
        );
        assert_eq!(archive.progress.last().and_then(|p| p.fraction), Some(0.3));
        assert!(!archive
            .events
            .iter()
            .any(|e| e.detail == PauseReason::PermissionLost.as_str()));
        assert_eq!(
            presence.state(engine.snapshot(), Some(&record), true, false, 105.0),
            Hidden
        );
    }
}

#[test]
fn apple_books_denied_access_pauses_time_and_presence_then_can_resume() {
    let (_directory, mut store) = make_store();
    let mut engine = TrackingEngine::new(&mut store, "UTC", 15.0).unwrap();
    let record = book("apple-fixture", "Apple Books fixture");
    let start = unix(1_700_000_000.0);
    assert_eq!(
        source(false, false, true, false),
        ReadingTrackingSource::AppleBooksNeedsAccess
    );
    let denied = TrackingInput {
        pause_reason: Some(PauseReason::PermissionLost),
        ..TrackingInput::reading(start, 100.0, &record)
    };
    engine.process(&mut store, &denied).unwrap();
    assert_eq!(
        engine.snapshot().pause_reason,
        Some(PauseReason::PermissionLost)
    );
    assert!(store.effective_intervals().unwrap().is_empty());
    let mut presence = ReadingPresencePolicy::default();
    presence.observe(&record.id, Some("1"), true, 100.0);
    assert_eq!(
        presence.state(engine.snapshot(), Some(&record), true, true, 100.0),
        Hidden
    );
    assert_eq!(
        source(false, false, true, true),
        ReadingTrackingSource::AppleBooks
    );
    engine
        .process(
            &mut store,
            &TrackingInput::reading(start.adding(1.0), 101.0, &record),
        )
        .unwrap();
    assert_eq!(engine.snapshot().phase, TrackerPhase::Reading);
    assert_eq!(engine.snapshot().pause_reason, None);
}

// MARK: - ReaderProgressDeliveryGateTests

#[test]
fn final_position_persists_once_without_creating_activity() {
    let (_directory, mut store) = make_store();
    let record = book("epub:test", "Synthetic");
    store.save_book(&record).unwrap();
    let mut engine = TrackingEngine::new(&mut store, "UTC", 15.0).unwrap();
    let date = unix(1_700_000_000.0);
    let mut first = progress(&record.id, date, "stillleaf-epub-location");
    first.fraction = Some(0.1);
    first.location = Some("Chapter 1".into());
    first.reliable = true;
    let input = TrackingInput {
        progress: Some(first.clone()),
        ..TrackingInput::reading(date, 100.0, &record)
    };
    engine.process(&mut store, &input).unwrap();
    engine
        .process(
            &mut store,
            &TrackingInput::paused(date.adding(1.0), 101.0, PauseReason::Background),
        )
        .unwrap();
    let seconds = engine.snapshot().session_seconds;
    let before = store.archive().unwrap();
    let mut last = first.clone();
    last.id = new_id();
    last.fraction = Some(0.12);
    engine.record_position(&mut store, &last).unwrap();
    let mut duplicate = last.clone();
    duplicate.id = new_id();
    duplicate.observed_at = date.adding(2.0);
    engine.record_position(&mut store, &duplicate).unwrap();
    let after = store.archive().unwrap();
    assert_eq!(after.progress.len(), before.progress.len() + 1);
    assert_eq!(after.progress.last().and_then(|p| p.fraction), Some(0.12));
    assert_eq!(after.intervals, before.intervals);
    assert_eq!(after.events, before.events);
    assert_eq!(engine.snapshot().phase, TrackerPhase::Paused);
    assert_eq!(engine.snapshot().session_seconds, seconds);
}

#[test]
fn continuous_burst_has_leading_and_bounded_trailing_deliveries() {
    let mut gate = ReaderProgressDeliveryGate::default();
    let mut deliveries = 0;
    let mut latest = 0;
    let mut delivered = -1;
    for tick in 0..600 {
        latest = tick;
        let now = tick as f64 / 60.0;
        if gate.request(now) == 0.0 && gate.deliver(now) {
            deliveries += 1;
            delivered = latest;
        }
    }
    assert_eq!(
        deliveries, 10,
        "Ten seconds of 60Hz input must not cause 600 tracking updates"
    );
    assert_eq!(delivered, 540);
    assert!(gate.pending());
    assert!(gate.deliver(10.0));
    delivered = latest;
    assert_eq!(
        delivered, 599,
        "Trailing delivery must read the host's newest position"
    );
}

#[test]
fn new_requests_do_not_starve_the_trailing_deadline() {
    let mut gate = ReaderProgressDeliveryGate::default();
    assert_eq!(gate.request(100.0), 0.0);
    gate.deliver(100.0);
    assert_close(gate.request(100.2), 0.8, 0.0001);
    assert_close(gate.request(100.9), 0.1, 0.0001);
    assert_eq!(gate.request(101.0), 0.0);
}

#[test]
fn close_flush_delivers_pending_once_without_waiting() {
    let mut gate = ReaderProgressDeliveryGate::default();
    assert!(!gate.deliver(0.0));
    gate.request(1.0);
    assert!(gate.deliver(1.0));
    assert!(gate.request(1.1) > 0.0);
    assert!(gate.deliver(1.1));
    assert!(!gate.pending());
    assert!(
        !gate.deliver(2.0),
        "A cancelled trailing callback cannot duplicate the close flush"
    );
}
