//! `ManualReadingEntryTests.swift`.
mod common;

use common::*;
use stillleaf_core::*;
use stillleaf_rules::{
    Clock, LibraryBookMatcher, ManualEntryIssue, ManualEntryParsing, ManualPages,
    ManualReadingEntry, PageFilter, PageStatistics, ReadingStatistics,
};

const ZONE: &str = "UTC";

fn now() -> SwiftDate {
    unix(1_790_000_000.0)
}

fn entry(
    end: Option<SwiftDate>,
    minutes: f64,
    pages: Option<ManualPages>,
    total: Option<i64>,
) -> ManualReadingEntry {
    ManualReadingEntry::new(
        "book",
        end.unwrap_or(now().adding(-3_600.0)),
        minutes * 60.0,
        pages,
        total,
        ZONE,
    )
}

#[test]
fn entry_needs_time_or_pages() {
    assert_eq!(
        entry(None, 0.0, None, None).issue(&[], now()),
        Some(ManualEntryIssue::NothingToLog)
    );
    assert_eq!(entry(None, 30.0, None, None).issue(&[], now()), None);
    assert_eq!(
        entry(None, 0.0, Some(ManualPages::Count(12)), None).issue(&[], now()),
        None
    );
    assert_eq!(
        entry(None, 30.0, Some(ManualPages::Count(12)), None).issue(&[], now()),
        None
    );
}

#[test]
fn future_and_implausible_entries_are_refused() {
    let later = Some(now().adding(600.0));
    assert_eq!(
        entry(later, 30.0, None, None).issue(&[], now()),
        Some(ManualEntryIssue::InFuture)
    );
    assert_eq!(
        entry(later, 0.0, Some(ManualPages::Count(3)), None).issue(&[], now()),
        Some(ManualEntryIssue::InFuture)
    );
    assert_eq!(
        entry(None, 25.0 * 60.0, None, None).issue(&[], now()),
        Some(ManualEntryIssue::DurationTooLong)
    );
    assert_eq!(
        entry(None, 0.0, Some(ManualPages::Count(0)), None).issue(&[], now()),
        Some(ManualEntryIssue::PagesNotPositive)
    );
    assert_eq!(
        entry(
            None,
            0.0,
            Some(ManualPages::Range { from: 40, to: 30 }),
            None
        )
        .issue(&[], now()),
        Some(ManualEntryIssue::PagesNotPositive)
    );
    assert_eq!(
        entry(None, 0.0, Some(ManualPages::Count(10_001)), None).issue(&[], now()),
        Some(ManualEntryIssue::PagesTooMany { limit: 10_000 })
    );
    assert_eq!(
        entry(
            None,
            0.0,
            Some(ManualPages::Range { from: 300, to: 350 }),
            Some(320)
        )
        .issue(&[], now()),
        Some(ManualEntryIssue::PageBeyondTotal { total: 320 })
    );
    assert_eq!(
        entry(
            None,
            0.0,
            Some(ManualPages::Range { from: 300, to: 320 }),
            Some(320)
        )
        .issue(&[], now()),
        None
    );
}

#[test]
fn only_time_can_overlap_time() {
    let existing = interval(
        "a",
        "s",
        "other",
        now().adding(-7_200.0),
        now().adding(-5_400.0),
        1_800.0,
        ZONE,
        ReadingMode::Automatic,
    );
    let clash = entry(Some(now().adding(-5_000.0)), 30.0, None, None)
        .issue(std::slice::from_ref(&existing), now());
    assert!(
        matches!(clash, Some(ManualEntryIssue::Overlaps { .. })),
        "overlap was not reported"
    );
    assert_eq!(
        entry(Some(now().adding(-3_600.0)), 30.0, None, None)
            .issue(std::slice::from_ref(&existing), now()),
        None
    );
    assert_eq!(
        entry(
            Some(now().adding(-5_000.0)),
            0.0,
            Some(ManualPages::Count(5)),
            None
        )
        .issue(&[existing], now()),
        None
    );
}

#[test]
fn records_carry_time_pages_and_position() {
    let records = entry(
        None,
        30.0,
        Some(ManualPages::Range { from: 10, to: 30 }),
        Some(300),
    )
    .records(now());
    assert_eq!(records.interval.mode, ReadingMode::Manual);
    assert_eq!(records.interval.duration, 1_800.0);
    assert_eq!(records.interval.end.since(records.interval.start), 1_800.0);
    let adjustment = records
        .events
        .iter()
        .find(|e| e.kind == "manualPageAdjustment")
        .and_then(|e| e.page_adjustment.clone())
        .unwrap();
    assert_eq!(adjustment.pages, 20);
    assert_eq!(adjustment.from_page, Some(10));
    assert_eq!(adjustment.to_page, Some(30));
    let progress = records.progress.unwrap();
    assert_eq!(progress.page, Some(30));
    assert_eq!(progress.total_pages, Some(300));
}

#[test]
fn pages_only_uses_a_zero_credit_marker() {
    let records = entry(None, 0.0, Some(ManualPages::Count(7)), None).records(now());
    assert_eq!(records.interval.duration, 0.0);
    assert_eq!(records.interval.end.since(records.interval.start), 1.0);
    assert!(!records.events.iter().any(|e| e.kind == "manualAddition"));
    assert_eq!(records.progress, None);
}

#[test]
fn parsers() {
    assert_eq!(ManualEntryParsing::duration("45"), Some(2_700.0));
    assert_eq!(ManualEntryParsing::duration("1h 20m"), Some(4_800.0));
    assert_eq!(ManualEntryParsing::duration("1h20"), Some(4_800.0));
    assert_eq!(ManualEntryParsing::duration("1:30"), Some(5_400.0));
    assert_eq!(ManualEntryParsing::duration("1.5h"), Some(5_400.0));
    assert_eq!(ManualEntryParsing::duration("0"), None);
    assert_eq!(ManualEntryParsing::duration("soon"), None);
    assert_eq!(
        ManualEntryParsing::clock("7:42 pm"),
        Some(Clock {
            hour: 19,
            minute: 42
        })
    );
    assert_eq!(
        ManualEntryParsing::clock("12 am"),
        Some(Clock { hour: 0, minute: 0 })
    );
    assert_eq!(
        ManualEntryParsing::clock("742p"),
        Some(Clock {
            hour: 19,
            minute: 42
        })
    );
    assert_eq!(
        ManualEntryParsing::clock("19:42"),
        Some(Clock {
            hour: 19,
            minute: 42
        })
    );
    assert_eq!(ManualEntryParsing::clock("25:00"), None);
}

#[test]
fn parsers_follow_the_documented_forms() {
    assert_eq!(ManualEntryParsing::duration("90 min"), Some(5_400.0));
    assert_eq!(ManualEntryParsing::duration("2 hours"), Some(7_200.0));
    assert_eq!(ManualEntryParsing::duration("1:30:30"), Some(5_430.0));
    assert_eq!(ManualEntryParsing::duration("1h, 5m"), Some(3_900.0));
    assert_eq!(
        ManualEntryParsing::duration("20 1h"),
        None,
        "a bare number must be last"
    );
    assert_eq!(ManualEntryParsing::duration("1:60"), None);
    assert_eq!(ManualEntryParsing::duration("5 parsecs"), None);
    assert_eq!(
        ManualEntryParsing::clock("7 pm"),
        Some(Clock {
            hour: 19,
            minute: 0
        })
    );
    assert_eq!(
        ManualEntryParsing::clock("12 pm"),
        Some(Clock {
            hour: 12,
            minute: 0
        })
    );
    assert_eq!(ManualEntryParsing::clock("13 pm"), None);
    assert_eq!(ManualEntryParsing::clock("7:5"), None);
}

#[test]
fn library_matcher_ranks_title_prefix_first() {
    let mut dune = authored("3", "Dune", Some("Frank Herbert"));
    dune.format = Some(BookFormat::Audiobook);
    let books = [
        authored("1", "The Left Hand of Darkness", Some("Ursula K. Le Guin")),
        authored("2", "Darkness at Noon", Some("Arthur Koestler")),
        dune,
    ];
    let ids = |query: &str, formats: Option<&[BookFormat]>| -> Vec<String> {
        LibraryBookMatcher::matches(query, &books, formats, 8)
            .into_iter()
            .map(|b| b.id)
            .collect()
    };
    assert_eq!(ids("dark", None), ["2", "1"]);
    assert_eq!(ids("le guin", None), ["1"]);
    assert!(ids("dune", Some(&[BookFormat::Text])).is_empty());
    assert!(ids(" ", None).is_empty());
}

#[test]
fn store_counts_manual_pages_towards_page_goals_without_crediting_time() {
    let (_directory, mut store) = make_store();
    let mut record = BookRecord::new(
        "openlibrary:OL1W",
        "Piranesi",
        "Open Library",
        SwiftDate::now(),
    );
    record.page_count = Some(272);
    let mut pages_only = entry(None, 0.0, Some(ManualPages::Count(20)), None);
    pages_only.book_id = record.id.clone();
    store
        .save_manual_entry(&record, &pages_only.records(now()))
        .unwrap();
    let archive = store.archive().unwrap();
    let intervals = store.effective_intervals().unwrap();
    let day = ReadingStatistics::day_key(pages_only.end, ZONE);
    let goals = [goal(
        "2000-01-01",
        20.0,
        Some(20.0),
        Some(DailyGoalUnit::Pages),
    )];
    let pages = PageStatistics::daily(
        &archive.events,
        &intervals,
        &goals,
        &[],
        ZONE,
        now().adding(-86_400.0),
        now(),
    );
    let today = pages.iter().find(|d| d.day == day).unwrap();
    assert_eq!(today.pages, 20);
    assert!(today.qualifies());
    let time = ReadingStatistics::daily(&intervals, &[], ZONE, now().adding(-86_400.0), now());
    assert_eq!(
        time.iter().find(|d| d.day == day).unwrap().credited_seconds,
        0.0
    );
    assert_eq!(
        PageStatistics::manual_pages(
            &archive.events,
            &intervals,
            &[],
            PageFilter::book(&record.id)
        ),
        20
    );
    assert_eq!(archive.books.first().and_then(|b| b.page_count), Some(272));
}

#[test]
fn store_refuses_inconsistent_ranges_and_leaves_nothing_behind() {
    let (_directory, mut store) = make_store();
    let record = book("b", "Book");
    let mut records = entry(None, 10.0, Some(ManualPages::Count(5)), None).records(now());
    for event in &mut records.events {
        if let Some(adjustment) = &mut event.page_adjustment {
            adjustment.pages = 5;
            adjustment.from_page = Some(10);
            adjustment.to_page = Some(30);
        }
    }
    assert!(store.save_manual_entry(&record, &records).is_err());
    let archive = store.archive().unwrap();
    assert!(archive.books.is_empty());
    assert!(archive.intervals.is_empty());
}

#[test]
fn older_records_decode_without_new_fields() {
    let record: BookRecord = serde_json::from_str(
        r#"{"id":"x","title":"Old","source":"manual","observedAt":0,"trackingExcluded":false,"sharingExcluded":false}"#,
    )
    .unwrap();
    assert_eq!(record.page_count, None);
    let evidence: ManualPageAdjustmentEvidence =
        serde_json::from_str(r#"{"pages":3,"recordedAt":0,"reason":"x"}"#).unwrap();
    assert_eq!(evidence.from_page, None);
}
