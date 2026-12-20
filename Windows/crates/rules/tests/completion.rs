//! `ReadingCompletionDatesTests.swift`.
mod common;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{BookHistory, ReadingCompletionDates, ZoneCalendar};

fn now() -> SwiftDate {
    unix(1_790_000_000.0)
}

#[test]
fn optional_dates_range_and_order() {
    let check = |start: Option<SwiftDate>, finish: Option<SwiftDate>| {
        ReadingCompletionDates::new(start, finish).validation_message(now())
    };
    assert_eq!(check(None, Some(now())), None);
    assert_eq!(check(Some(now()), None), None);
    assert_eq!(check(None, None), None);
    assert!(check(Some(now()), Some(now().adding(-1.0))).is_some());
    assert!(check(None, Some(now().adding(1.0))).is_some());
    assert!(check(None, Some(unix(f64::NAN))).is_some());
    assert!(check(
        None,
        Some(ReadingCompletionDates::earliest_date().adding(-1.0))
    )
    .is_some());
}

#[test]
fn selection_preserves_exact_instant_and_wall_time_across_dst() {
    let calendar = ZoneCalendar::identified("America/Los_Angeles").unwrap();
    let original = calendar.date_from(2026, 3, 7, 16, 35, 17);
    let next_day = calendar.add_days(original, 1);
    let selected = ReadingCompletionDates::selecting(next_day, Some(original), &calendar, now());
    assert_eq!(calendar.components(selected).hour, 16);
    assert_eq!(selected.since(original), 23.0 * 3600.0);
    let fractional = original.adding(0.12345);
    assert_eq!(
        ReadingCompletionDates::selecting(original, Some(fractional), &calendar, now()),
        fractional
    );
}

#[test]
fn selection_in_a_skipped_hour_takes_the_first_instant_after_the_gap() {
    let calendar = ZoneCalendar::identified("America/Los_Angeles").unwrap();
    let original = calendar.date_from(2026, 3, 7, 2, 30, 0);
    let spring_forward = calendar.date_from(2026, 3, 8, 12, 0, 0);
    let selected =
        ReadingCompletionDates::selecting(spring_forward, Some(original), &calendar, now());
    // `.nextTime`: 02:30 does not exist on March 8, so the result is 03:00 PDT (10:00Z).
    assert_eq!(selected, iso("2026-03-08T10:00:00Z"));
}

#[test]
fn old_completion_payload_decodes_unknown_start() {
    let evidence: BookCompletionEvidence =
        serde_json::from_str(r#"{"finishedAt":12345,"source":"You","imported":false}"#).unwrap();
    assert_eq!(evidence.started_at, None);
}

#[test]
fn dates_persist_export_and_reject_invalid_evidence() {
    let (directory, mut store) = make_store();
    let record = book("synthetic", "Synthetic");
    store.save_book(&record).unwrap();
    let start = now().adding(-86_400.0);
    let evidence = BookCompletionEvidence {
        started_at: Some(start),
        finished_at: Some(now()),
        source: "You".into(),
        imported: false,
    };
    let mut done = event(
        &new_id(),
        now(),
        "bookCompleted",
        Some(&record.id),
        None,
        "test",
    );
    done.completion = Some(evidence.clone());
    store.append_event(&done).unwrap();
    let mut bad = done.clone();
    bad.id = new_id();
    bad.completion = Some(BookCompletionEvidence {
        started_at: Some(now().adding(1.0)),
        ..evidence.clone()
    });
    assert!(store.append_event(&bad).is_err());
    let events = store.archive().unwrap().events;
    assert_eq!(
        events.iter().filter(|e| e.kind == "bookCompleted").count(),
        1
    );
    assert_eq!(
        BookHistory::completed_books(&[record], &events)
            .first()
            .and_then(|e| e.started_at),
        Some(start)
    );
    let export = directory.path().join("backup.json");
    store.export_json(&export).unwrap();
    let mut restored = ReadingStore::open(directory.path().join("restored.sqlite")).unwrap();
    restored.import_json(&export).unwrap();
    let restored_completion = restored
        .archive()
        .unwrap()
        .events
        .into_iter()
        .find(|e| e.kind == "bookCompleted")
        .and_then(|e| e.completion);
    assert_eq!(restored_completion, Some(evidence));
    let csv = directory.path().join("csv");
    store.export_csv(&csv).unwrap();
    let text = std::fs::read_to_string(csv.join("events.csv")).unwrap();
    assert!(text.split('\n').next().unwrap().ends_with(",started_at"));
    assert!(!text
        .split('\n')
        .find(|line| line.contains(",bookCompleted,"))
        .unwrap()
        .ends_with(','));
}
