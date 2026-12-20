//! `ManualPageAdjustmentStoreTests.swift` and the store parts of `ManualReadingEntryTests.swift`.

mod store_common;

use stillleaf_core::*;
use store_common::*;

fn automatic(book: &str) -> ReadingInterval {
    interval(
        "interval",
        "session",
        book,
        0.0,
        10.0,
        ReadingMode::Automatic,
    )
}

fn adjustment_event(
    id: &str,
    date: SwiftDate,
    book: Option<&str>,
    session: Option<&str>,
    evidence: Option<ManualPageAdjustmentEvidence>,
) -> AuditEvent {
    let mut event = event(id, date, "manualPageAdjustment", "Manual page adjustment.");
    event.book_id = book.map(Into::into);
    event.session_id = session.map(Into::into);
    event.page_adjustment = evidence;
    event
}

#[test]
fn adjustment_persists_round_trips_exports_and_deletes_with_session() {
    let (directory, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let span = automatic("book");
    store.append_interval(&span).unwrap();
    let evidence = adjustment(123, span.end.adding(3_600.0), "Correct last night's total");
    let mut event = adjustment_event(
        "adjustment",
        span.end,
        Some("book"),
        Some("session"),
        Some(evidence.clone()),
    );
    event.detail = "User added 123 pages to this session.".into();
    store.append_event(&event).unwrap();
    store.append_event(&event).unwrap();
    let archive = store.archive().unwrap();
    assert_eq!(
        archive
            .events
            .iter()
            .filter(|e| e.id == "adjustment")
            .count(),
        1
    );
    assert_eq!(
        archive
            .events
            .iter()
            .find(|e| e.id == "adjustment")
            .unwrap()
            .page_adjustment,
        Some(evidence.clone())
    );

    let export = directory.path().join("history.json");
    store.export_json(&export).unwrap();
    let mut imported = open(&directory, "imported.sqlite");
    imported.import_json(&export).unwrap();
    assert_eq!(
        imported
            .archive()
            .unwrap()
            .events
            .iter()
            .find(|e| e.id == "adjustment")
            .unwrap()
            .page_adjustment,
        Some(evidence)
    );

    let csv = directory.path().join("csv");
    store.export_csv(&csv).unwrap();
    let events = std::fs::read_to_string(csv.join("events.csv")).unwrap();
    assert!(events.contains("adjustment_pages,adjustment_recorded_at,adjustment_reason"));
    assert!(events.contains(
        "adjustment,2023-11-14T22:13:30Z,manualPageAdjustment,book,session,User added 123 pages to this session.,,,,,,,,,,,123,2023-11-14T23:13:30Z,Correct last night's total,,,,,,\n"
    ), "{events}");

    imported.delete_book("book").unwrap();
    assert!(!imported
        .archive()
        .unwrap()
        .events
        .iter()
        .any(|e| e.page_adjustment.is_some()));
    store.delete_session("session").unwrap();
    assert!(!store
        .archive()
        .unwrap()
        .events
        .iter()
        .any(|e| e.page_adjustment.is_some()));
}

#[test]
fn adjustment_requires_valid_evidence_and_a_matching_interval() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let span = automatic("book");
    store.append_interval(&span).unwrap();
    let valid = adjustment(1, span.end, "Manual correction");
    let with = |evidence: ManualPageAdjustmentEvidence| {
        adjustment_event(
            &new_id(),
            span.end,
            Some("book"),
            Some("session"),
            Some(evidence),
        )
    };

    store
        .append_event(&adjustment_event(
            "within-tolerance",
            span.end.adding(0.0005),
            Some("book"),
            Some("session"),
            Some(adjustment(1, span.end.adding(1.0), "Manual correction")),
        ))
        .unwrap();
    for pages in [0, -1, 1_000_001] {
        assert!(is_invalid(store.append_event(&with(adjustment(
            pages,
            span.end,
            "Manual correction"
        )))));
    }
    assert!(is_invalid(store.append_event(&with(adjustment(
        1,
        span.end.adding(-1.0),
        "Manual correction"
    )))));
    for reason in [
        String::new(),
        "   ".into(),
        "a".repeat(513),
        "line\nbreak".into(),
    ] {
        assert!(is_invalid(
            store.append_event(&with(adjustment(1, span.end, &reason)))
        ));
    }
    let mut ranged = adjustment(20, span.end, "Range");
    ranged.from_page = Some(10);
    ranged.to_page = Some(30);
    store.append_event(&with(ranged.clone())).unwrap();
    ranged.to_page = None;
    assert!(is_invalid(store.append_event(&with(ranged))));

    let mut wrong_kind = with(valid.clone());
    wrong_kind.kind = "pageTurn".into();
    assert!(is_invalid(store.append_event(&wrong_kind)));
    assert!(is_invalid(store.append_event(&adjustment_event(
        &new_id(),
        span.end,
        None,
        Some("session"),
        Some(valid.clone())
    ))));
    assert_eq!(
        store
            .append_event(&adjustment_event(
                &new_id(),
                span.end,
                Some("missing"),
                Some("session"),
                Some(valid.clone())
            ))
            .unwrap_err(),
        ReadingStoreError::InvalidData("typed event refers to an unknown book".into())
    );
    assert!(is_invalid(store.append_event(&adjustment_event(
        &new_id(),
        span.end,
        Some("book"),
        None,
        Some(valid.clone())
    ))));
    assert_eq!(
        store
            .append_event(&adjustment_event(
                &new_id(),
                span.end,
                Some("book"),
                Some("missing"),
                Some(valid.clone())
            ))
            .unwrap_err(),
        ReadingStoreError::InvalidData(
            "page event does not belong to a recorded session interval".into()
        )
    );
    assert!(is_invalid(store.append_event(&adjustment_event(
        &new_id(),
        span.end.adding(0.002),
        Some("book"),
        Some("session"),
        Some(adjustment(1, span.end.adding(1.0), "Manual correction"))
    ))));
    assert!(is_invalid(store.append_event(&adjustment_event(
        &new_id(),
        span.end,
        Some("book"),
        Some("session"),
        None
    ))));
    let mut both = with(valid.clone());
    both.page_turn = Some(page_turn(1, 2));
    assert_eq!(
        store.append_event(&both).unwrap_err(),
        ReadingStoreError::InvalidData(format!("event {} has multiple typed payloads", both.id))
    );

    let manual = interval("manual", "manual", "book", 20.0, 30.0, ReadingMode::Manual);
    store.append_interval(&manual).unwrap();
    // A person's own page count may sit on time they entered by hand...
    store
        .append_event(&adjustment_event(
            "on-manual",
            manual.end,
            Some("book"),
            Some("manual"),
            Some(adjustment(1, manual.end, "Manual correction")),
        ))
        .unwrap();
    // ...but only at the interval's end, and observed page turns still need a tracked session.
    assert!(is_invalid(store.append_event(&adjustment_event(
        &new_id(),
        manual.end.adding(1.0),
        Some("book"),
        Some("manual"),
        Some(adjustment(1, manual.end.adding(2.0), "Manual correction"))
    ))));
    let mut observed = event(&new_id(), manual.end, "pageTurn", "Observed");
    observed.book_id = Some("book".into());
    observed.session_id = Some("manual".into());
    observed.page_turn = Some(page_turn(1, 2));
    assert!(is_invalid(store.append_event(&observed)));
    observed.session_id = Some("session".into());
    observed.date = span.end;
    store.append_event(&observed).unwrap();
}

#[test]
fn page_sources_added_by_a_rolled_back_transaction_are_forgotten() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store.append_interval(&automatic("book")).unwrap();
    let mut audiobook = book("audio", "Listening");
    audiobook.format = Some(BookFormat::Audiobook);
    // The interval is appended (and indexed as a page source) before the invalid progress fails.
    let listening = interval("listen", "ls", "audio", 100.0, 110.0, ReadingMode::Manual);
    let mut position = progress("pos", "audio", at(110.0), "manual-audio");
    position.session_id = Some("ls".into());
    position.audio = Some(AudiobookProgress {
        position_seconds: 5.0,
        duration_seconds: 1.0,
    });
    assert!(store
        .save_audiobook(&audiobook, &position, Some(&listening))
        .is_err());
    store.save_book(&book("audio", "Listening")).unwrap();
    let evidence = adjustment(1, at(110.0), "Manual correction");
    assert_eq!(
        store
            .append_event(&adjustment_event(
                "x",
                at(110.0),
                Some("audio"),
                Some("ls"),
                Some(evidence)
            ))
            .unwrap_err(),
        ReadingStoreError::InvalidData(
            "page event does not belong to a recorded session interval".into()
        )
    );
}

#[test]
fn invalid_imported_adjustment_is_rejected_atomically_and_legacy_event_decodes() {
    let (directory, mut store) = make_store();
    store.save_book(&book("kept", "Kept")).unwrap();
    let before = store.archive().unwrap();
    let span = automatic("book");
    let mut file = archive();
    file.books = vec![book("book", "Synthetic")];
    file.intervals = vec![span.clone()];
    file.events = vec![adjustment_event(
        "invalid",
        span.end,
        Some("book"),
        Some("session"),
        Some(adjustment(1_000_001, span.end, "Manual correction")),
    )];
    let url = directory.path().join("invalid.json");
    write_archive(&url, &file);
    assert_eq!(
        store.import_json(&url).unwrap_err(),
        ReadingStoreError::InvalidData("invalid manual page-adjustment event invalid".into())
    );
    let mut after = store.archive().unwrap();
    after.exported_at = before.exported_at;
    assert_eq!(after, before);

    let legacy: AuditEvent =
        codec::decode(br#"{"id":"legacy","date":1700000000000,"kind":"legacy","detail":"old"}"#)
            .unwrap();
    assert!(legacy.page_adjustment.is_none());
}

/// `ManualReadingEntry(...).records(now:)` for the cases these tests need.
fn manual_records(
    end: SwiftDate,
    seconds: f64,
    pages: Option<(i64, Option<(i64, i64)>)>,
    now: SwiftDate,
) -> ManualEntryRecords {
    let session = new_id();
    let start = end.adding(-(if seconds > 0.0 { seconds } else { 1.0 }));
    let interval = ReadingInterval {
        id: new_id(),
        session_id: session.clone(),
        book_id: "book".into(),
        start,
        end,
        duration: seconds.max(0.0),
        timezone_id: "UTC".into(),
        mode: ReadingMode::Manual,
        disposition: IntervalDisposition::Credited,
        audio_session_id: None,
    };
    let mut events = vec![];
    if seconds > 0.0 {
        let mut addition = AuditEvent::new(
            now,
            "manualAddition",
            "User-entered reading time; elapsed duration supplied manually.",
        );
        addition.book_id = Some("book".into());
        addition.session_id = Some(session.clone());
        events.push(addition);
    }
    if let Some((count, range)) = pages {
        let mut logged = AuditEvent::new(
            end,
            "manualPageAdjustment",
            format!("User logged {count} pages manually."),
        );
        logged.book_id = Some("book".into());
        logged.session_id = Some(session.clone());
        let recorded_at = if now > end { now } else { end };
        logged.page_adjustment = Some(ManualPageAdjustmentEvidence {
            pages: count,
            recorded_at,
            reason: "Pages logged manually".into(),
            from_page: range.map(|r| r.0),
            to_page: range.map(|r| r.1),
        });
        events.push(logged);
    }
    ManualEntryRecords {
        interval,
        events,
        progress: None,
    }
}

#[test]
fn store_saves_manual_pages_without_crediting_time() {
    let (_dir, mut store) = make_store();
    let now = SwiftDate::from_unix(1_790_000_000.0);
    let mut piranesi = BookRecord::new("book", "Piranesi", "Open Library", now.adding(-7_200.0));
    piranesi.page_count = Some(272);
    // Real time first, then a pages-only entry that sits inside it.
    store
        .save_manual_entry(
            &piranesi,
            &manual_records(now.adding(-3_000.0), 1_800.0, None, now),
        )
        .unwrap();
    let pages_only = manual_records(now.adding(-3_600.0), 0.0, Some((20, None)), now);
    store.save_manual_entry(&piranesi, &pages_only).unwrap();

    let archive = store.archive().unwrap();
    let intervals = store.effective_intervals().unwrap();
    assert_eq!(intervals.len(), 2);
    let marker = intervals
        .iter()
        .find(|i| i.id == pages_only.interval.id)
        .unwrap();
    assert_eq!(marker.duration, 0.0);
    assert_eq!(marker.end.since(marker.start), 1.0);
    assert_eq!(intervals.iter().map(|i| i.duration).sum::<f64>(), 1_800.0);
    assert_eq!(archive.books[0].page_count, Some(272));
    let logged = archive
        .events
        .iter()
        .find(|e| e.kind == "manualPageAdjustment")
        .unwrap();
    assert_eq!(logged.page_adjustment.as_ref().unwrap().pages, 20);
    assert_eq!(
        archive
            .events
            .iter()
            .filter(|e| e.kind == "bookMetadataObserved")
            .count(),
        1
    );
}

#[test]
fn store_refuses_inconsistent_ranges_and_leaves_nothing_behind() {
    let (_dir, mut store) = make_store();
    let now = SwiftDate::from_unix(1_790_000_000.0);
    let mut records = manual_records(now.adding(-3_600.0), 600.0, Some((5, None)), now);
    for event in &mut records.events {
        if let Some(evidence) = event.page_adjustment.as_mut() {
            evidence.from_page = Some(10);
            evidence.to_page = Some(30);
        }
    }
    assert!(is_invalid(store.save_manual_entry(
        &BookRecord::new("book", "Book", "manual", now),
        &records
    )));
    let archive = store.archive().unwrap();
    assert!(archive.books.is_empty());
    assert!(archive.intervals.is_empty());
    assert!(archive.events.is_empty());
    assert!(
        store.effective_intervals().unwrap().is_empty(),
        "the rolled-back interval is not cached"
    );

    let mut foreign = manual_records(now.adding(-3_600.0), 600.0, None, now);
    foreign.events[0].book_id = Some("other".into());
    assert_eq!(
        store
            .save_manual_entry(&BookRecord::new("book", "Book", "manual", now), &foreign)
            .unwrap_err(),
        ReadingStoreError::InvalidData(
            "manual entry evidence must belong to this book and session".into()
        )
    );
}
