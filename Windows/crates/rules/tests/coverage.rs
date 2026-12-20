//! `ReadingCoverageTests.swift`.
mod common;

use std::collections::HashSet;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{
    NativeReaderPosition, PageFilter, PageStatistics, ReadingCoverage, ReadingSessionGrouping,
};

fn spine(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn backtracking_partial_overlap_and_new_session() {
    let mut coverage = ReadingCoverage::new();
    let turn = |a: i64, b: i64| evidence(a, b, 1, "apple");
    assert_eq!(coverage.pages(&turn(10, 11), "b", "s"), 1);
    assert_eq!(coverage.pages(&turn(10, 11), "b", "s"), 0);
    assert_eq!(coverage.pages(&turn(9, 12), "b", "s"), 2);
    assert_eq!(coverage.pages(&turn(10, 11), "b", "later"), 1);
}

#[test]
fn learning_and_hiding_footer_total_does_not_reset_coverage() {
    let mut coverage = ReadingCoverage::new();
    let mut turn = evidence(10, 11, 1, "apple");
    assert_eq!(coverage.pages(&turn, "b", "s"), 1);
    turn.total_pages = Some(100);
    assert_eq!(coverage.pages(&turn, "b", "s"), 0);
    turn.total_pages = None;
    assert_eq!(coverage.pages(&turn, "b", "s"), 0);
}

#[test]
fn native_content_survives_reflow_and_accumulates_partial_screens() {
    let mut coverage = ReadingCoverage::new();
    let turn = |lower: i64, upper: i64, page: i64| PageTurnEvidence {
        content: Some(ReaderContentCoverage {
            resource: "one.xhtml".into(),
            lower,
            upper,
        }),
        ..evidence(page, page + 1, 1, "native")
    };
    assert_eq!(coverage.pages(&turn(0, 100, 1), "b", "s"), 1);
    assert_eq!(coverage.pages(&turn(0, 50, 8), "b", "s"), 0);
    assert_eq!(coverage.pages(&turn(50, 150, 1), "b", "s"), 0);
    assert_eq!(coverage.pages(&turn(100, 200, 1), "b", "s"), 1);
    assert_eq!(coverage.pages(&turn(0, 100, 1), "b", "later"), 1);
}

#[test]
fn date_filter_does_not_recredit_earlier_coverage_and_round_trip_preserves_it() {
    let date = unix(1_700_000_000.0);
    let kept = auto(&new_id(), "s", "b", date, 10.0);
    let events: Vec<AuditEvent> = [1.0, 3.0]
        .iter()
        .map(|s| {
            page_turn(
                &new_id(),
                date.adding(*s),
                "b",
                "s",
                evidence(10, 11, 1, "apple"),
            )
        })
        .collect();
    let decoded: Vec<AuditEvent> =
        serde_json::from_slice(&serde_json::to_vec(&events).unwrap()).unwrap();
    assert_eq!(
        PageStatistics::pages(
            &decoded,
            std::slice::from_ref(&kept),
            &[],
            PageFilter::default()
        ),
        1
    );
    let from = PageFilter {
        from: Some(date.adding(2.0)),
        ..PageFilter::default()
    };
    assert_eq!(
        PageStatistics::pages(&decoded, std::slice::from_ref(&kept), &[], from),
        0
    );
    assert_eq!(
        PageStatistics::pages(&decoded, &[excluded(kept)], &[], PageFilter::default()),
        0
    );
}

#[test]
fn display_split_keeps_session_coverage_for_pages_pace_and_visibility() {
    let date = unix(1_700_000_000.0);
    let intervals: Vec<ReadingInterval> = (0..3)
        .map(|index| {
            let result = auto(
                &format!("i{index}"),
                "s",
                "b",
                date.adding((index * 10) as f64),
                10.0,
            );
            if index == 1 {
                excluded(result)
            } else {
                result
            }
        })
        .collect();
    let events: Vec<AuditEvent> = [5.0, 25.0]
        .iter()
        .map(|s| {
            page_turn(
                &new_id(),
                date.adding(*s),
                "b",
                "s",
                evidence(10, 11, 1, "apple"),
            )
        })
        .collect();
    let groups = ReadingSessionGrouping::default_groups(&intervals, &[]);
    assert_eq!(groups.len(), 2);
    let per_group: Vec<i64> = groups
        .iter()
        .map(|g| PageStatistics::pages(&events, &intervals, &[], PageFilter::within(&g.intervals)))
        .collect();
    assert_eq!(per_group, [1, 0]);
    assert_eq!(
        PageStatistics::pages_per_minute(
            &events,
            &intervals,
            &[],
            PageFilter::within(&groups[0].intervals)
        ),
        Some(6.0)
    );
    assert_eq!(
        PageStatistics::pages_per_minute(
            &events,
            &intervals,
            &[],
            PageFilter::within(&groups[1].intervals)
        ),
        None
    );
    let visible =
        ReadingSessionGrouping::visible_groups(&groups, &events, &[], None, &HashSet::new());
    assert_eq!(
        visible.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
        [groups[0].id.as_str()]
    );
    let surviving: Vec<ReadingInterval> = intervals
        .iter()
        .filter(|i| i.disposition != IntervalDisposition::Excluded)
        .cloned()
        .collect();
    let split: HashSet<String> = [surviving[1].id.clone()].into();
    let explicit = ReadingSessionGrouping::groups(
        &surviving,
        &[],
        ReadingSessionGrouping::MAXIMUM_BREAK,
        &split,
    );
    assert_eq!(
        ReadingSessionGrouping::visible_groups(&explicit, &events, &[], None, &HashSet::new())
            .len(),
        1
    );
}

#[test]
fn whole_book_fraction_uses_measured_content_denominator() {
    let position: NativeReaderPosition = serde_json::from_str(
        r#"{"href":"two.xhtml","page":3,"totalPages":9,"visiblePages":1,"bookOffset":900,"bookTotal":1200}"#,
    )
    .unwrap();
    let chapters = spine(&["one.xhtml", "two.xhtml"]);
    let observation = position
        .observation("b", &chapters, SwiftDate::now())
        .unwrap();
    assert_eq!(observation.fraction, Some(0.75));
    assert_eq!(observation.total_pages, None);
    let mut invalid = position.clone();
    invalid.book_total = Some(0);
    assert_eq!(invalid.observation("b", &chapters, SwiftDate::now()), None);
}

#[test]
fn native_position_is_chapter_scoped_and_never_manufactures_whole_book_percentage() {
    let position: NativeReaderPosition = serde_json::from_str(
        r#"{"href":"one.xhtml","page":8,"totalPages":20,"visiblePages":1,"lower":120,"upper":320}"#,
    )
    .unwrap();
    let observation = position
        .observation("b", &spine(&["one.xhtml", "two.xhtml"]), SwiftDate::now())
        .unwrap();
    assert_eq!(
        observation.location.as_deref(),
        Some("Chapter 1 of 2 · Page 8 of 20")
    );
    assert_eq!(observation.page, None);
    assert_eq!(observation.total_pages, None);
    assert_eq!(observation.fraction, None);
    assert!(observation.reliable);
    assert_eq!(
        position
            .forward_coverage(&spine(&["one.xhtml"]))
            .and_then(|e| e.content)
            .map(|c| c.lower),
        Some(120)
    );
    assert_eq!(
        position.observation("b", &spine(&["other.xhtml"]), SwiftDate::now()),
        None
    );
}

#[test]
fn new_screen_evidence_credits_one_spread_and_preserves_legacy_evidence() {
    let legacy: NativeReaderPosition = serde_json::from_str(
        r#"{"href":"one.xhtml","page":3,"totalPages":7,"visiblePages":2,"lower":0,"upper":200}"#,
    )
    .unwrap();
    let chapters = spine(&["one.xhtml"]);
    assert_eq!(
        legacy.forward_coverage(&chapters).map(|e| e.pages_read),
        Some(2)
    );
    let mut screen = legacy.clone();
    screen.page_unit = Some("screen".into());
    screen.visible_pages = 1;
    screen.total_pages = 4;
    screen.page = 2;
    let screen_evidence = screen.forward_coverage(&chapters).unwrap();
    assert_eq!(screen_evidence.pages_read, 1);
    assert_eq!(screen_evidence.visible_pages, 1);
    assert_eq!(screen_evidence.layout_signature, "stillleaf-screen-v2");
    assert_eq!(screen_evidence.content, legacy.content());
    let date = unix(1_700_000_000.0);
    let kept = auto(&new_id(), "s", "b", date, 20.0);
    let at = |evidence: PageTurnEvidence, seconds: f64| {
        let mut event = page_turn(&new_id(), date.adding(seconds), "b", "s", evidence);
        event.detail = "Screen traversal".into();
        event
    };
    // Reflowing coordinates does not let another turn over the same content earn a phantom page.
    screen.page = 3;
    screen.total_pages = 8;
    let reflowed = screen.forward_coverage(&chapters).unwrap();
    let events = vec![at(screen_evidence.clone(), 1.0), at(reflowed, 2.0)];
    let intervals = std::slice::from_ref(&kept);
    assert_eq!(
        PageStatistics::pages(&events, intervals, &[], PageFilter::default()),
        1
    );
    assert_eq!(
        PageStatistics::snapshot(&events, intervals, &[]).pages(PageFilter::default(), false),
        1
    );
    let encoded = serde_json::to_vec(&events).unwrap();
    let decoded: Vec<AuditEvent> = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded.len(), events.len());
    assert_eq!(decoded[0].page_turn, events[0].page_turn);
    let legacy_evidence = legacy.forward_coverage(&chapters).unwrap();
    let round_trip: PageTurnEvidence =
        serde_json::from_slice(&serde_json::to_vec(&legacy_evidence).unwrap()).unwrap();
    assert_eq!(round_trip, legacy_evidence);
    let mixed = [at(legacy_evidence, 1.0), at(screen_evidence, 2.0)];
    assert_eq!(
        PageStatistics::pages(&mixed, intervals, &[], PageFilter::default()),
        2,
        "Legacy audit credit stays unchanged; a unit toggle cannot recredit its text"
    );
    screen.visible_pages = 2;
    assert!(
        !screen.is_valid(&chapters),
        "New screen payloads cannot inflate credit to two"
    );
}
