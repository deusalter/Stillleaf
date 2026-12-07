//! `ReadingSessionGroupingTests.swift`.
mod common;

use std::collections::HashSet;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::ReadingSessionGrouping;

const ORIGIN: f64 = 1_700_000_000.0;

fn at(seconds: f64) -> SwiftDate {
    unix(ORIGIN).adding(seconds)
}

fn fragment(
    id: &str,
    session: &str,
    book: &str,
    start: f64,
    end: f64,
    duration: f64,
    mode: ReadingMode,
) -> ReadingInterval {
    interval(id, session, book, at(start), at(end), duration, "UTC", mode)
}

fn simple(id: &str, start: f64, end: f64, duration: f64) -> ReadingInterval {
    fragment(
        id,
        "session",
        "book",
        start,
        end,
        duration,
        ReadingMode::Automatic,
    )
}

fn ids(groups: &[stillleaf_rules::ReadingSessionGroup]) -> Vec<&str> {
    groups.iter().map(|g| g.id.as_str()).collect()
}

#[test]
fn automatic_fragments_and_short_interruptions_group_without_crediting_gaps() {
    let intervals = vec![
        fragment(
            "pause-b",
            "new",
            "book",
            14.0,
            21.0,
            7.0,
            ReadingMode::Automatic,
        ),
        fragment(
            "checkpoint-b",
            "same",
            "book",
            1.0,
            5.0,
            4.0,
            ReadingMode::Automatic,
        ),
        fragment(
            "pause-a",
            "same",
            "book",
            6.0,
            10.0,
            4.0,
            ReadingMode::Automatic,
        ),
        fragment(
            "checkpoint-a",
            "same",
            "book",
            0.0,
            1.0,
            1.0,
            ReadingMode::Automatic,
        ),
    ];
    let groups = ReadingSessionGrouping::default_groups(&intervals, &[]);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].id, "checkpoint-a");
    let members: Vec<&str> = groups[0].intervals.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        members,
        ["checkpoint-a", "checkpoint-b", "pause-a", "pause-b"]
    );
    assert_eq!(groups[0].start, at(0.0));
    assert_eq!(groups[0].end, at(21.0));
    assert_eq!(groups[0].credited_seconds, 16.0);
}

#[test]
fn exact_maximum_break_and_other_activity_separate_groups() {
    let exact_break = [
        simple("first", 0.0, 10.0, 10.0),
        simple("second", 1_210.0, 1_220.0, 10.0),
    ];
    assert_eq!(
        ReadingSessionGrouping::default_groups(&exact_break, &[]).len(),
        2
    );

    let interrupted = [
        fragment(
            "a1",
            "session",
            "a",
            0.0,
            10.0,
            10.0,
            ReadingMode::Automatic,
        ),
        fragment("b", "session", "b", 12.0, 20.0, 8.0, ReadingMode::Automatic),
        fragment(
            "a2",
            "session",
            "a",
            22.0,
            30.0,
            8.0,
            ReadingMode::Automatic,
        ),
    ];
    assert_eq!(
        ids(&ReadingSessionGrouping::default_groups(&interrupted, &[])),
        ["a1", "b", "a2"]
    );
}

#[test]
fn excluded_activity_and_explicit_split_are_barriers() {
    let intervals = [
        simple("before", 0.0, 10.0, 10.0),
        excluded(simple("excluded", 11.0, 12.0, 1.0)),
        simple("after-excluded", 13.0, 20.0, 7.0),
        simple("after-split", 20.0, 30.0, 10.0),
    ];
    let splits: HashSet<String> = ["after-split".to_owned()].into();
    let groups = ReadingSessionGrouping::groups(
        &intervals,
        &[],
        ReadingSessionGrouping::MAXIMUM_BREAK,
        &splits,
    );
    assert_eq!(ids(&groups), ["before", "after-excluded", "after-split"]);
    assert!(!groups
        .iter()
        .flat_map(|g| &g.intervals)
        .any(|i| i.id == "excluded"));
}

#[test]
fn manual_uses_session_identity_and_imported_intervals_stay_separate() {
    let intervals = [
        fragment(
            "manual-a",
            "manual",
            "book",
            0.0,
            10.0,
            10.0,
            ReadingMode::Manual,
        ),
        fragment(
            "manual-b",
            "manual",
            "book",
            10_000.0,
            10_010.0,
            10.0,
            ReadingMode::Manual,
        ),
        fragment(
            "manual-new",
            "other",
            "book",
            10_011.0,
            10_020.0,
            9.0,
            ReadingMode::Manual,
        ),
        fragment(
            "import-a",
            "import",
            "book",
            10_021.0,
            10_030.0,
            9.0,
            ReadingMode::Imported,
        ),
        fragment(
            "import-b",
            "import",
            "book",
            10_030.0,
            10_040.0,
            10.0,
            ReadingMode::Imported,
        ),
    ];
    let groups = ReadingSessionGrouping::default_groups(&intervals, &[]);
    let counts: Vec<usize> = groups.iter().map(|g| g.intervals.len()).collect();
    assert_eq!(counts, [2, 1, 1, 1]);
}

#[test]
fn merges_allow_grouping_and_timezone_does_not_change_presentation_session() {
    let first = fragment(
        "source",
        "session",
        "source",
        0.0,
        10.0,
        10.0,
        ReadingMode::Automatic,
    );
    let mut second = fragment(
        "target",
        "session",
        "target",
        12.0,
        20.0,
        8.0,
        ReadingMode::Automatic,
    );
    second.timezone_id = "America/Los_Angeles".into();
    let groups =
        ReadingSessionGrouping::default_groups(&[first, second], &[merge("source", "target")]);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].book_id, "target");
    assert_eq!(groups[0].credited_seconds, 18.0);
}
