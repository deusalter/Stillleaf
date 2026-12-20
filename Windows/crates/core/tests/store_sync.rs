//! `mergeSynced` and `SyncTombstones`, following `FolderSyncScenario.swift` where it calls them.

mod store_common;

use stillleaf_core::*;
use store_common::*;

fn minutes(book: &str, session: &str, from: f64, to: f64) -> ReadingInterval {
    interval(
        &format!("{session}-interval"),
        session,
        book,
        from * 60.0,
        to * 60.0,
        ReadingMode::Automatic,
    )
}

fn journal(store: &mut ReadingStore) -> HistoryArchive {
    let data = store.encoded_archive(None).unwrap().unwrap();
    store.decode_archive(&data).unwrap()
}

fn sessions(store: &mut ReadingStore) -> Vec<String> {
    store
        .effective_intervals()
        .unwrap()
        .into_iter()
        .map(|i| i.session_id)
        .collect()
}

#[test]
fn a_second_device_receives_books_history_and_progress_but_not_device_paths() {
    let directory = temp();
    let mut mac = open(&directory, "mac.sqlite");
    let mut phone = open(&directory, "phone.sqlite");
    let mut shared = book("epub:abc", "The Shared Book");
    shared.cover_path = Some("C:/covers/abc.png".into());
    shared.cover_source = Some("epub".into());
    mac.save_book(&shared).unwrap();
    mac.append_interval(&minutes("epub:abc", "mac-1", 0.0, 20.0))
        .unwrap();
    let mut place = progress("p", "epub:abc", at(1_200.0), "stillleaf-epub-location");
    place.fraction = Some(0.25);
    mac.append_progress(&place).unwrap();

    let arrival = phone
        .merge_synced(&journal(&mut mac), &SyncTombstones::default())
        .unwrap();
    assert_eq!((arrival.added_books, arrival.added_intervals), (1, 1));
    assert!(
        arrival.added_events >= 2,
        "the metadata event and the progress observation: {arrival:?}"
    );
    let received = phone.archive().unwrap();
    assert_eq!(received.progress.len(), 1);
    assert_eq!(received.books[0].cover_path, None);
    assert_eq!(received.books[0].cover_source, None);
    // Merging the same journal again changes nothing.
    let again = phone
        .merge_synced(&journal(&mut mac), &SyncTombstones::default())
        .unwrap();
    assert!(!again.changed_anything(), "{again:?}");

    // A book the phone already has keeps the phone's record.
    let mut local = book("epub:abc", "The Shared Book");
    local.cover_path = Some("D:/phone/abc.png".into());
    local.observed_at = at(10.0);
    phone.save_book(&local).unwrap();
    phone
        .merge_synced(&journal(&mut mac), &SyncTombstones::default())
        .unwrap();
    assert_eq!(
        phone.archive().unwrap().books[0].cover_path.as_deref(),
        Some("D:/phone/abc.png")
    );
}

/// Scenario step 5: reading recorded on both devices for the same minutes.
#[test]
fn overlapping_sessions_give_way_to_the_journal_that_already_has_time() {
    let directory = temp();
    let mut mac = open(&directory, "mac.sqlite");
    let mut phone = open(&directory, "phone.sqlite");
    for store in [&mut mac, &mut phone] {
        store.save_book(&book("book", "Shared")).unwrap();
    }
    mac.append_interval(&minutes("book", "mac-1", 0.0, 20.0))
        .unwrap();
    phone
        .merge_synced(&journal(&mut mac), &SyncTombstones::default())
        .unwrap();
    phone
        .append_interval(&minutes("book", "phone-1", 30.0, 50.0))
        .unwrap();
    let back = mac
        .merge_synced(&journal(&mut phone), &SyncTombstones::default())
        .unwrap();
    assert_eq!(back.added_intervals, 1);

    mac.append_interval(&minutes("book", "mac-clash", 100.0, 120.0))
        .unwrap();
    phone
        .append_interval(&minutes("book", "phone-clash", 110.0, 130.0))
        .unwrap();
    let clash = phone
        .merge_synced(&journal(&mut mac), &SyncTombstones::default())
        .unwrap();
    assert_eq!(clash.skipped_sessions, ["mac-clash"]);
    let mac_clash = mac
        .merge_synced(&journal(&mut phone), &SyncTombstones::default())
        .unwrap();
    assert_eq!(mac_clash.skipped_sessions, ["phone-clash"]);
    assert_eq!(mac.effective_intervals().unwrap().len(), 3);
    assert_eq!(phone.effective_intervals().unwrap().len(), 3);
    assert_eq!(sessions(&mut mac), ["mac-1", "phone-1", "mac-clash"]);
    assert_eq!(sessions(&mut phone), ["mac-1", "phone-1", "phone-clash"]);
}

#[test]
fn of_two_overlapping_newcomers_the_later_one_gives_way_with_its_events() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Shared")).unwrap();
    let mut incoming = archive();
    incoming.books = vec![book("book", "Shared")];
    incoming.intervals = vec![
        minutes("book", "first", 0.0, 10.0),
        minutes("book", "second", 5.0, 15.0),
    ];
    let mut turn = event("turn", at(900.0), "pageTurn", "Observed");
    turn.book_id = Some("book".into());
    turn.session_id = Some("second".into());
    turn.page_turn = Some(page_turn(1, 2));
    incoming.events = vec![turn];
    let report = store
        .merge_synced(&incoming, &SyncTombstones::default())
        .unwrap();
    assert_eq!(report.skipped_sessions, ["second"]);
    assert_eq!(report.added_intervals, 1);
    assert_eq!(
        report.added_events, 0,
        "the page event left with its session"
    );
    assert_eq!(sessions(&mut store), ["first"]);
}

#[test]
fn a_session_edited_differently_on_both_devices_keeps_this_devices_edit() {
    let directory = temp();
    let mut mac = open(&directory, "mac.sqlite");
    let mut phone = open(&directory, "phone.sqlite");
    mac.save_book(&book("book", "Shared")).unwrap();
    mac.append_interval(&interval(
        "original",
        "s",
        "book",
        0.0,
        100.0,
        ReadingMode::Automatic,
    ))
    .unwrap();
    phone
        .merge_synced(&journal(&mut mac), &SyncTombstones::default())
        .unwrap();

    let trim = |id: &str, to: f64| {
        correction(
            id,
            &["original"],
            vec![interval(
                &format!("{id}-r"),
                "s",
                "book",
                0.0,
                to,
                ReadingMode::Automatic,
            )],
            "trim",
        )
    };
    mac.correct(&trim("mac-edit", 40.0)).unwrap();
    phone.correct(&trim("phone-edit", 60.0)).unwrap();
    let goal = GoalChange {
        id: "goal".into(),
        effective_day: "2025-01-01".into(),
        minutes: 30.0,
        pages: None,
        created_at: at(0.0),
        primary_unit: None,
    };
    phone.set_goal(&goal).unwrap();
    let report = mac
        .merge_synced(&journal(&mut phone), &SyncTombstones::default())
        .unwrap();
    assert_eq!(report.skipped_corrections, 1);
    assert_eq!(report.added_intervals, 0);
    assert_eq!(
        report.added_events, 1,
        "the rest of the journal still arrives"
    );
    assert_eq!(ids(&mac.effective_intervals().unwrap()), ["mac-edit-r"]);
    assert_eq!(mac.archive().unwrap().corrections.len(), 1);
}

/// Scenario steps 6 and 9: deletions travel as tombstones and are not undone by the other journal.
#[test]
fn tombstoned_sessions_and_books_are_not_brought_back() {
    let directory = temp();
    let mut mac = open(&directory, "mac.sqlite");
    let mut phone = open(&directory, "phone.sqlite");
    mac.save_book(&book("book", "Shared")).unwrap();
    mac.append_interval(&minutes("book", "mac-1", 0.0, 20.0))
        .unwrap();
    mac.append_interval(&minutes("book", "mac-2", 30.0, 40.0))
        .unwrap();
    phone
        .merge_synced(&journal(&mut mac), &SyncTombstones::default())
        .unwrap();

    mac.delete_session("mac-1").unwrap();
    let mut tombstones = SyncTombstones::default();
    tombstones.delete_session("mac-1", at(10_000.0));
    let report = mac.merge_synced(&journal(&mut phone), &tombstones).unwrap();
    assert!(!report.changed_anything(), "{report:?}");
    assert_eq!(sessions(&mut mac), ["mac-2"]);

    mac.delete_book("book").unwrap();
    tombstones.delete_book("book", SwiftDate::now());
    mac.merge_synced(&journal(&mut phone), &tombstones).unwrap();
    assert!(mac.archive().unwrap().books.is_empty());
    assert!(mac.archive().unwrap().intervals.is_empty());

    // Imported again after its deletion, the book is new as far as the tombstone is concerned.
    let mut again = book("book", "Shared");
    again.observed_at = SwiftDate::now().adding(60.0);
    phone.delete_book("book").unwrap();
    phone.save_book(&again).unwrap();
    phone
        .append_interval(&minutes("book", "phone-again", 300.0, 310.0))
        .unwrap();
    let revived = mac.merge_synced(&journal(&mut phone), &tombstones).unwrap();
    assert_eq!((revived.added_books, revived.added_intervals), (1, 1));
}

#[test]
fn tombstones_filter_whole_correction_chains_and_their_dependents() {
    let mut file = archive();
    file.books = vec![book("a", "A"), book("b", "B")];
    file.intervals = vec![
        interval("i1", "gone", "a", 0.0, 10.0, ReadingMode::Automatic),
        interval("i2", "kept", "a", 20.0, 30.0, ReadingMode::Automatic),
        interval("i3", "other", "b", 40.0, 50.0, ReadingMode::Automatic),
    ];
    // c1 splits i1 into a kept-session piece; c2 builds on that piece. Both go with the session.
    file.corrections = vec![
        correction(
            "c1",
            &["i1"],
            vec![interval(
                "r1",
                "kept",
                "a",
                0.0,
                5.0,
                ReadingMode::Automatic,
            )],
            "split",
        ),
        correction(
            "c2",
            &["r1"],
            vec![interval(
                "r2",
                "kept",
                "a",
                0.0,
                4.0,
                ReadingMode::Automatic,
            )],
            "trim",
        ),
        correction(
            "c3",
            &["i2"],
            vec![interval(
                "r3",
                "kept",
                "a",
                20.0,
                25.0,
                ReadingMode::Automatic,
            )],
            "trim",
        ),
    ];
    let mut on_gone = event("e1", at(10.0), "note", "");
    on_gone.session_id = Some("gone".into());
    let mut on_b = event("e2", at(50.0), "note", "");
    on_b.book_id = Some("b".into());
    file.events = vec![on_gone, on_b, event("e3", at(0.0), "note", "")];
    file.progress = vec![progress("p", "b", at(50.0), "x")];
    file.merges = vec![BookMerge {
        id: "m".into(),
        source_id: "a".into(),
        target_id: "b".into(),
        active: true,
        date: at(0.0),
    }];

    let mut tombstones = SyncTombstones::default();
    assert!(tombstones.filtering(&file) == file);
    tombstones.delete_session("gone", at(100.0));
    tombstones.delete_book("b", at(0.0));
    let filtered = tombstones.filtering(&file);
    assert_eq!(
        filtered
            .books
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>(),
        ["a"]
    );
    assert_eq!(
        filtered
            .intervals
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        ["i2"]
    );
    assert_eq!(
        filtered
            .corrections
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["c3"]
    );
    assert_eq!(
        filtered
            .events
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["e3"]
    );
    assert!(filtered.progress.is_empty() && filtered.merges.is_empty());

    // A book observed after its tombstone is not covered.
    let mut newer = book("b", "B");
    newer.observed_at = at(1.0);
    assert!(!tombstones.covers(&newer));
    assert!(tombstones.covers(&book("b", "B")));
}

#[test]
fn tombstones_merge_keep_the_later_date_prune_and_encode_like_the_mac() {
    let mut mine = SyncTombstones::default();
    mine.delete_session("s", at(10.0));
    mine.delete_session("", at(10.0));
    assert_eq!(mine.sessions.len(), 1);
    let mut theirs = SyncTombstones::default();
    theirs.delete_session("s", at(5.0));
    assert!(
        !mine.merge(&theirs),
        "an older date for a known deletion is nothing new"
    );
    theirs.delete_session("s", at(20.0));
    theirs.delete_book("b", at(1.0));
    assert!(mine.merge(&theirs));
    assert_eq!(mine.sessions["s"], at(20.0));
    mine.prune(at(2.0));
    assert!(mine.books.is_empty());
    assert_eq!(mine.sessions.len(), 1);

    let text = String::from_utf8(codec::encode(&mine).unwrap()).unwrap();
    assert_eq!(text, r#"{"books":{},"sessions":{"s":1700000020000.0}}"#);
    let decoded: SyncTombstones =
        codec::decode(br#"{"books":{"b":1700000000000},"sessions":{}}"#).unwrap();
    assert_eq!(decoded.books["b"], at(0.0));
    assert!(
        codec::decode::<SyncTombstones>(br#"{"books":{}}"#).is_err(),
        "both keys are required, as in Swift"
    );

    let mut report = SyncMergeReport {
        added_intervals: 1,
        ..Default::default()
    };
    report.add(&SyncMergeReport {
        skipped_sessions: vec!["x".into()],
        skipped_corrections: 2,
        ..Default::default()
    });
    assert!(report.changed_anything());
    assert_eq!(
        (report.skipped_sessions.len(), report.skipped_corrections),
        (1, 2)
    );
    assert!(!SyncMergeReport::default().changed_anything());
}

#[test]
fn rows_that_lose_their_book_or_source_interval_are_left_out() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("local", "Local")).unwrap();
    let mut incoming = archive();
    incoming.books = vec![book("remote", "Remote")];
    incoming.intervals = vec![interval(
        "ri",
        "rs",
        "remote",
        0.0,
        10.0,
        ReadingMode::Automatic,
    )];
    let mut turn = event("turn", at(10.0), "pageTurn", "Observed");
    turn.book_id = Some("remote".into());
    turn.session_id = Some("rs".into());
    turn.page_turn = Some(page_turn(1, 2));
    incoming.events = vec![turn];
    incoming.progress = vec![progress("rp", "remote", at(10.0), "x")];

    // The remote book is tombstoned on this device: everything hanging off it stays out.
    let mut tombstones = SyncTombstones::default();
    tombstones.delete_book("remote", at(0.0));
    let report = store.merge_synced(&incoming, &tombstones).unwrap();
    assert!(!report.changed_anything(), "{report:?}");
    let after = store.archive().unwrap();
    assert_eq!(after.books.len(), 1);
    assert!(after
        .events
        .iter()
        .all(|e| e.kind == "bookMetadataObserved"));

    // Without the tombstone, the page event arrives with its source interval.
    let report = store
        .merge_synced(&incoming, &SyncTombstones::default())
        .unwrap();
    assert_eq!(
        (
            report.added_books,
            report.added_intervals,
            report.added_events
        ),
        (1, 1, 2)
    );
    let mut future = incoming.clone();
    future.version = 3;
    assert_eq!(
        store
            .merge_synced(&future, &SyncTombstones::default())
            .unwrap_err(),
        ReadingStoreError::InvalidData("unsupported archive version 3".into())
    );
}
