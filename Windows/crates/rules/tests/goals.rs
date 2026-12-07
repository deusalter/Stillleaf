//! `ReadingGoalsTests.swift`.
mod common;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{BookHistory, ReadingGoals};

fn annual(id: &str, date: SwiftDate, year: i64, books: Option<i64>) -> AuditEvent {
    let mut result = event(
        id,
        date,
        "annualGoalChanged",
        None,
        None,
        "Annual goal changed.",
    );
    result.annual_goal = Some(AnnualGoalEvidence { year, books });
    result
}

fn review(id: &str, date: SwiftDate, book: &str, text: Option<&str>) -> AuditEvent {
    let mut result = event(
        id,
        date,
        "bookReviewed",
        Some(book),
        None,
        "Review changed.",
    );
    result.review = Some(BookReviewEvidence {
        text: text.map(str::to_owned),
    });
    result
}

#[test]
fn legacy_goal_decoding_resolves_pages_when_present_otherwise_minutes() {
    let minutes: GoalChange = serde_json::from_str(
        r#"{"id":"minutes","effectiveDay":"2026-01-01","minutes":20,"createdAt":1767225600000}"#,
    )
    .unwrap();
    let pages: GoalChange = serde_json::from_str(
        r#"{"id":"pages","effectiveDay":"2026-01-01","minutes":20,"pages":12,"createdAt":1767225600000}"#,
    )
    .unwrap();
    assert_eq!(minutes.primary_unit, None);
    assert_eq!(minutes.resolved_unit(), DailyGoalUnit::Minutes);
    assert_eq!(pages.primary_unit, None);
    assert_eq!(pages.resolved_unit(), DailyGoalUnit::Pages);
}

#[test]
fn daily_progress_uses_historical_primary_mode_and_retains_independent_targets() {
    let goals = [
        goal("2026-01-01", 30.0, Some(12.0), Some(DailyGoalUnit::Minutes)),
        goal("2026-01-03", 30.0, Some(12.0), Some(DailyGoalUnit::Pages)),
        goal("2026-01-05", 30.0, Some(12.0), Some(DailyGoalUnit::Minutes)),
    ];
    let minute_day = ReadingGoals::daily("2026-01-02", 20, 900.0, &goals);
    assert_eq!(minute_day.unit, DailyGoalUnit::Minutes);
    assert_eq!(minute_day.value, 15.0);
    assert_eq!(minute_day.target, Some(30.0));
    assert_eq!(minute_day.fraction, 0.5);
    assert!(!minute_day.reached);

    let page_day = ReadingGoals::daily("2026-01-04", 12, 0.0, &goals);
    assert_eq!(page_day.unit, DailyGoalUnit::Pages);
    assert_eq!(page_day.value, 12.0);
    assert_eq!(page_day.target, Some(12.0));
    assert_eq!(page_day.fraction, 1.0);
    assert!(page_day.reached);

    let switched_back = ReadingGoals::daily("2026-01-06", 0, 1_800.0, &goals);
    assert_eq!(switched_back.unit, DailyGoalUnit::Minutes);
    assert_eq!(switched_back.target, Some(30.0));
    assert!(switched_back.reached);
}

#[test]
fn same_day_goal_uses_archive_order_like_existing_daily_statistics() {
    let goals = [
        goal("2026-01-01", 10.0, None, Some(DailyGoalUnit::Minutes)),
        goal("2026-01-01", 40.0, None, Some(DailyGoalUnit::Minutes)),
    ];
    assert_eq!(
        ReadingGoals::daily("2026-01-01", 0, 0.0, &goals).target,
        Some(40.0)
    );
}

#[test]
fn annual_target_latest_timestamp_then_id_and_no_goal() {
    let date = unix(1_800_000_000.0);
    let events = [
        annual("a", date, 2027, Some(10)),
        annual("z", date, 2027, Some(20)),
        annual("later", date.adding(1.0), 2027, None),
        annual("other", date.adding(2.0), 2028, Some(30)),
    ];
    assert_eq!(ReadingGoals::annual_target(2026, &events), None);
    assert_eq!(ReadingGoals::annual_target(2027, &events), None);
    assert_eq!(ReadingGoals::annual_target(2028, &events), Some(30));
    assert_eq!(ReadingGoals::annual_target(2027, &events[..2]), Some(20));
}

#[test]
fn finished_count_uses_configured_year_boundary_dedup_corrections_and_now() {
    let books = [
        book("source", "Source"),
        book("target", "Target"),
        book("cleared", "Cleared"),
        book("future", "Future"),
        book("undated", "Undated"),
    ];
    let boundary = iso("2027-01-01T00:30:00Z"); // Still 2026 in Los Angeles.
    let now = iso("2027-06-01T00:00:00Z");
    let events = [
        completion("source-done", "source", boundary, Some(boundary), false),
        completion("target-done", "target", boundary, Some(boundary), false),
        completion("cleared-old", "cleared", boundary, Some(boundary), false),
        completion("cleared-new", "cleared", boundary.adding(1.0), None, false),
        completion(
            "future",
            "future",
            iso("2028-01-01T00:00:00Z"),
            Some(iso("2027-12-01T00:00:00Z")),
            false,
        ),
        completion("undated", "undated", boundary, None, false),
    ];
    let merges = [merge("source", "target")];
    assert_eq!(
        ReadingGoals::finished_count(2026, "America/Los_Angeles", &books, &events, &merges, now),
        1
    );
    assert_eq!(
        ReadingGoals::finished_count(2027, "UTC", &books, &events, &merges, now),
        1
    );
}

#[test]
fn finished_count_selects_completion_after_canonicalizing_merged_ids() {
    let books = [
        book("source", "Source copy"),
        book("target", "Canonical copy"),
    ];
    let merges = [merge("source", "target")];
    let old_finish = iso("2026-06-01T00:00:00Z");
    let corrected_finish = iso("2027-06-01T00:00:00Z");
    let now = iso("2028-01-01T00:00:00Z");
    let imported = vec![
        completion("old", "source", old_finish, Some(old_finish), true),
        completion(
            "corrected",
            "target",
            corrected_finish,
            Some(corrected_finish),
            true,
        ),
    ];
    assert_eq!(
        ReadingGoals::finished_count(2026, "UTC", &books, &imported, &merges, now),
        0
    );
    assert_eq!(
        ReadingGoals::finished_count(2027, "UTC", &books, &imported, &merges, now),
        1
    );

    let mut manual_override = imported.clone();
    manual_override.push(completion(
        "manual",
        "source",
        corrected_finish.adding(1.0),
        Some(old_finish),
        false,
    ));
    assert_eq!(
        ReadingGoals::finished_count(2026, "UTC", &books, &manual_override, &merges, now),
        1
    );
    assert_eq!(
        ReadingGoals::finished_count(2027, "UTC", &books, &manual_override, &merges, now),
        0
    );
}

#[test]
fn annual_goal_review_and_goal_mode_persist_through_json_and_csv() {
    let (directory, mut source) = make_store();
    let record = book("book", "Synthetic");
    source.save_book(&record).unwrap();
    let daily = GoalChange {
        id: "goal".into(),
        effective_day: "2027-01-01".into(),
        minutes: 25.0,
        pages: Some(15.0),
        created_at: unix(1_800_000_000.0),
        primary_unit: Some(DailyGoalUnit::Pages),
    };
    source.set_goal(&daily).unwrap();
    source
        .append_event(&annual("annual", unix(1_800_000_000.0), 2027, Some(24)))
        .unwrap();
    source
        .append_event(&review(
            "review",
            unix(1_800_000_001.0),
            &record.id,
            Some("A careful, local review."),
        ))
        .unwrap();

    let json = directory.path().join("history.json");
    source.export_json(&json).unwrap();
    let (_other, mut destination) = make_store();
    destination.import_json(&json).unwrap();
    let archive = destination.archive().unwrap();
    assert_eq!(archive.goals.first(), Some(&daily));
    assert_eq!(
        archive
            .events
            .iter()
            .find(|e| e.id == "annual")
            .and_then(|e| e.annual_goal.clone()),
        Some(AnnualGoalEvidence {
            year: 2027,
            books: Some(24)
        })
    );
    assert_eq!(
        BookHistory::review(&record.id, &archive.events).as_deref(),
        Some("A careful, local review.")
    );

    let csv = directory.path().join("csv");
    destination.export_csv(&csv).unwrap();
    let goals_csv = std::fs::read_to_string(csv.join("goals.csv")).unwrap();
    let events_csv = std::fs::read_to_string(csv.join("events.csv")).unwrap();
    assert!(goals_csv.contains("primary_unit"));
    assert!(goals_csv.contains("pages"));
    assert!(events_csv
        .contains("annual_goal_year,annual_goal_state,annual_goal_books,review_state,review_text"));
    assert!(events_csv.contains("A careful, local review."));
}

#[test]
fn review_latest_correction_clear_and_validation() {
    let date = unix(1_800_000_000.0);
    let mut events = vec![
        review("first", date, "book", Some("First")),
        review("second", date, "book", Some("Second")),
    ];
    assert_eq!(
        BookHistory::review("book", &events).as_deref(),
        Some("Second")
    );
    events.push(review("clear", date.adding(1.0), "book", None));
    assert_eq!(BookHistory::review("book", &events), None);

    let (_directory, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_event(&review("valid", date, "book", Some(&"é".repeat(50_000))))
        .unwrap();
    assert!(store
        .append_event(&review("too-long", date, "book", Some(&"x".repeat(50_001))))
        .is_err());
    assert!(store
        .append_event(&event(
            "missing",
            date,
            "bookReviewed",
            Some("book"),
            None,
            "Missing evidence"
        ))
        .is_err());
    let mut bad_year = annual("bad-year", date, 0, Some(1));
    bad_year.detail = "Bad".into();
    assert!(store.append_event(&bad_year).is_err());
    assert!(store
        .append_event(&annual("bad-target", date, 2027, Some(10_001)))
        .is_err());
}

#[test]
fn legacy_event_decodes_without_goal_or_review_evidence() {
    let event: AuditEvent = serde_json::from_str(
        r#"{"id":"legacy","date":1800000000000,"kind":"legacy","detail":"old"}"#,
    )
    .unwrap();
    assert_eq!(event.annual_goal, None);
    assert_eq!(event.review, None);
}

#[test]
fn joint_goal_save_rolls_back_daily_on_annual_conflict() {
    let (_directory, mut store) = make_store();
    let original = annual("fixed", SwiftDate::now(), 2027, Some(12));
    store.append_event(&original).unwrap();
    let persisted = store.archive().unwrap().events[0].clone();
    let mut conflict = persisted;
    conflict.annual_goal = Some(AnnualGoalEvidence {
        year: 2027,
        books: Some(24),
    });
    let daily = goal("2027-01-01", 30.0, Some(20.0), Some(DailyGoalUnit::Minutes));
    assert!(store
        .set_reading_goals(Some(&daily), Some(&conflict), None)
        .is_err());
    let archive = store.archive().unwrap();
    assert!(archive.goals.is_empty());
    assert_eq!(ReadingGoals::annual_target(2027, &archive.events), Some(12));
}
