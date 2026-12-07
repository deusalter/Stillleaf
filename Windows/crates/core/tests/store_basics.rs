//! Ported from `BooksCoreTests.swift` (store cases) plus checks of the on-disk format.

mod store_common;

use base64::{engine::general_purpose::STANDARD, Engine};
use stillleaf_core::store::validation;
use stillleaf_core::*;
use store_common::*;

#[test]
fn overlaps_are_rejected_and_duplicates_compare_canonically() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let one = interval("one", "s1", "book", 0.0, 10.0, ReadingMode::Automatic);
    store.append_interval(&one).unwrap();
    let error = store
        .append_interval(&interval(
            "two",
            "s2",
            "book",
            5.0,
            12.0,
            ReadingMode::Automatic,
        ))
        .unwrap_err();
    assert_eq!(
        error,
        ReadingStoreError::InvalidData("intervals one and two overlap".into())
    );
    let error = store
        .append_interval(&interval(
            "zero",
            "s0",
            "book",
            -5.0,
            2.0,
            ReadingMode::Automatic,
        ))
        .unwrap_err();
    assert_eq!(
        error,
        ReadingStoreError::InvalidData("intervals zero and one overlap".into())
    );
    assert_eq!(
        error.to_string(),
        "Invalid reading history: intervals zero and one overlap"
    );

    // Touching is not overlapping, and the identical row again is accepted once.
    store
        .append_interval(&interval(
            "adjacent",
            "s3",
            "book",
            10.0,
            20.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    store.append_interval(&one).unwrap();
    let mut changed = one.clone();
    changed.duration = 9.0;
    assert_eq!(
        store.append_interval(&changed).unwrap_err(),
        ReadingStoreError::Conflict("interval id one already exists".into())
    );
    assert!(is_invalid(store.append_interval(&interval(
        "orphan",
        "s4",
        "missing",
        30.0,
        40.0,
        ReadingMode::Automatic
    ))));
    assert_eq!(
        ids(&store.effective_intervals().unwrap()),
        ["one", "adjacent"]
    );
}

#[test]
fn page_markers_neither_conflict_nor_shield() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_interval(&interval(
            "real",
            "s1",
            "book",
            0.0,
            100.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    let mut marker = interval("marker", "pages", "book", 50.0, 51.0, ReadingMode::Manual);
    marker.duration = 0.0;
    store.append_interval(&marker).unwrap();
    // The marker sits between the two real intervals in order, but does not hide their overlap.
    assert!(is_invalid(store.append_interval(&interval(
        "late",
        "s2",
        "book",
        90.0,
        120.0,
        ReadingMode::Automatic
    ))));
    // Zero-credit intervals longer than a minute are not markers, so they are invalid.
    let mut long = interval("long", "s3", "book", 200.0, 300.0, ReadingMode::Manual);
    long.duration = 0.0;
    assert_eq!(
        store.append_interval(&long).unwrap_err(),
        ReadingStoreError::InvalidData("invalid interval long".into())
    );
    // An automatic zero-duration interval is not a marker either.
    let mut automatic = interval(
        "auto-zero",
        "s4",
        "book",
        400.0,
        401.0,
        ReadingMode::Automatic,
    );
    automatic.duration = 0.0;
    assert!(is_invalid(store.append_interval(&automatic)));
    assert_eq!(
        ids(&store.effective_intervals().unwrap()),
        ["real", "marker"]
    );
    // A whole archive with a marker inside time also validates.
    let snapshot = store.archive().unwrap();
    validation::validate(&snapshot).unwrap();
}

#[test]
fn corrections_remain_auditable_and_session_deletion_removes_dependents() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let original = interval(
        "original",
        "session",
        "book",
        0.0,
        100.0,
        ReadingMode::Manual,
    );
    store.append_interval(&original).unwrap();
    let replacement = interval("trimmed", "session", "book", 0.0, 40.0, ReadingMode::Manual);
    store
        .correct(&correction(
            "correction",
            &["original"],
            vec![replacement.clone()],
            "trim",
        ))
        .unwrap();
    assert_eq!(store.effective_intervals().unwrap(), vec![replacement]);
    assert_eq!(store.archive().unwrap().intervals, vec![original]);

    store.delete_session("session").unwrap();
    assert!(store.effective_intervals().unwrap().is_empty());
    assert!(store.archive().unwrap().corrections.is_empty());
}

#[test]
fn correcting_an_inactive_interval_or_reusing_an_id_is_refused() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_interval(&interval(
            "original",
            "s",
            "book",
            0.0,
            100.0,
            ReadingMode::Manual,
        ))
        .unwrap();
    let fix = correction(
        "c",
        &["original"],
        vec![interval("r", "s", "book", 0.0, 50.0, ReadingMode::Manual)],
        "trim",
    );
    store.correct(&fix).unwrap();
    store.correct(&fix).unwrap();
    let mut different = fix.clone();
    different.reason = "other".into();
    assert_eq!(
        store.correct(&different).unwrap_err(),
        ReadingStoreError::Conflict("correction id c already exists".into())
    );
    let again = correction(
        "c2",
        &["original"],
        vec![interval("r2", "s", "book", 0.0, 20.0, ReadingMode::Manual)],
        "again",
    );
    assert_eq!(
        store.correct(&again).unwrap_err(),
        ReadingStoreError::InvalidData("correction c2 refers to inactive interval original".into())
    );
}

#[test]
fn deleting_one_split_session_preserves_its_effective_sibling() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let original = interval(
        "original",
        "original-session",
        "book",
        0.0,
        20.0,
        ReadingMode::Manual,
    );
    let first = interval(
        "first",
        "first-session",
        "book",
        0.0,
        10.0,
        ReadingMode::Manual,
    );
    let second = interval(
        "second",
        "second-session",
        "book",
        10.0,
        20.0,
        ReadingMode::Manual,
    );
    store.append_interval(&original).unwrap();
    store
        .correct(&correction(
            "split",
            &["original"],
            vec![first.clone(), second],
            "split",
        ))
        .unwrap();

    store.delete_session("second-session").unwrap();
    assert_eq!(store.effective_intervals().unwrap(), vec![first]);
    assert!(store.archive().unwrap().corrections.is_empty());
}

#[test]
fn deleting_book_across_reassignment_does_not_lose_target_or_resurrect_source() {
    {
        let (_dir, mut store) = make_store();
        store.save_book(&book("source", "Source")).unwrap();
        store.save_book(&book("target", "Target")).unwrap();
        store
            .append_interval(&interval(
                "original-a",
                "session-a",
                "source",
                0.0,
                10.0,
                ReadingMode::Manual,
            ))
            .unwrap();
        let reassigned = interval(
            "reassigned-a",
            "session-a",
            "target",
            0.0,
            10.0,
            ReadingMode::Manual,
        );
        store
            .correct(&correction(
                "c",
                &["original-a"],
                vec![reassigned.clone()],
                "reassign",
            ))
            .unwrap();
        store.delete_book("source").unwrap();
        assert_eq!(store.effective_intervals().unwrap(), vec![reassigned]);
    }
    {
        let (_dir, mut store) = make_store();
        store.save_book(&book("source", "Source")).unwrap();
        store.save_book(&book("target", "Target")).unwrap();
        store
            .append_interval(&interval(
                "original-b",
                "session-b",
                "source",
                0.0,
                10.0,
                ReadingMode::Manual,
            ))
            .unwrap();
        let reassigned = interval(
            "reassigned-b",
            "session-b",
            "target",
            0.0,
            10.0,
            ReadingMode::Manual,
        );
        store
            .correct(&correction(
                "c",
                &["original-b"],
                vec![reassigned],
                "reassign",
            ))
            .unwrap();
        store.delete_book("target").unwrap();
        assert!(store.effective_intervals().unwrap().is_empty());
        assert!(store
            .archive()
            .unwrap()
            .books
            .iter()
            .any(|b| b.id == "source"));
    }
}

#[test]
fn insertion_order_wins_when_wall_clock_moves_backward() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_interval(&interval(
            "original",
            "s",
            "book",
            0.0,
            10.0,
            ReadingMode::Manual,
        ))
        .unwrap();
    let first = interval("first", "s", "book", 0.0, 9.0, ReadingMode::Manual);
    let second = interval("second", "s", "book", 0.0, 8.0, ReadingMode::Manual);
    let mut c1 = correction("c1", &["original"], vec![first], "first");
    c1.created_at = at(100.0);
    let mut c2 = correction(
        "c2",
        &["first"],
        vec![second.clone()],
        "second after clock rollback",
    );
    c2.created_at = at(50.0);
    store.correct(&c1).unwrap();
    store.correct(&c2).unwrap();
    assert_eq!(store.effective_intervals().unwrap(), vec![second.clone()]);
    // Rows come back in recorded order, so a reopened store applies them the same way.
    let path = store.path().to_path_buf();
    drop(store);
    let mut reopened = ReadingStore::open(&path).unwrap();
    assert_eq!(reopened.effective_intervals().unwrap(), vec![second]);
}

#[test]
fn invalid_goals_dates_and_huge_durations_are_rejected() {
    let (_dir, mut store) = make_store();
    let goal = |minutes: f64, day: &str| GoalChange {
        id: new_id(),
        effective_day: day.into(),
        minutes,
        pages: None,
        created_at: at(0.0),
        primary_unit: None,
    };
    assert_eq!(
        store.set_goal(&goal(0.0, "2025-01-01")).unwrap_err(),
        ReadingStoreError::InvalidData("goal has an invalid day or duration".into())
    );
    assert!(is_invalid(store.set_goal(&goal(20.0, "2025-02-29"))));
    assert!(is_invalid(store.set_goal(&goal(20.0, "2025-1-01"))));
    store.set_goal(&goal(20.0, "2024-02-29")).unwrap();
    let mut pages_without_count = goal(20.0, "2025-01-01");
    pages_without_count.primary_unit = Some(DailyGoalUnit::Pages);
    assert!(is_invalid(store.set_goal(&pages_without_count)));

    store.save_book(&book("book", "Synthetic")).unwrap();
    let mut point = interval("point", "point", "book", 0.0, 0.0, ReadingMode::Imported);
    point.duration = 1.0;
    assert!(is_invalid(store.append_interval(&point)));
    let mut inflated = interval(
        "inflated",
        "inflated",
        "book",
        0.0,
        10.0,
        ReadingMode::Imported,
    );
    inflated.duration = 30.0;
    assert!(is_invalid(store.append_interval(&inflated)));
    let mut within = interval("within", "within", "book", 0.0, 10.0, ReadingMode::Imported);
    within.duration = 12.0;
    store.append_interval(&within).unwrap();
    assert!(is_invalid(store.append_interval(&interval(
        "s",
        "s",
        "book",
        100.0,
        100.0 + 400.0 * 86_400.0,
        ReadingMode::Imported
    ))));
    let mut zone = interval("zone", "zone", "book", 200.0, 210.0, ReadingMode::Imported);
    zone.timezone_id = "Mars/Olympus_Mons".into();
    assert!(is_invalid(store.append_interval(&zone)));
    zone.timezone_id = "America/Los_Angeles".into();
    store.append_interval(&zone).unwrap();
    let future = BookRecord::new(
        "future",
        "Future",
        "manual",
        SwiftDate::from_unix(8_000_000_000.0),
    );
    assert_eq!(
        store.save_book(&future).unwrap_err(),
        ReadingStoreError::InvalidData("book id and title are required".into())
    );
    assert!(is_invalid(store.save_book(&book("blank", " \n"))));
}

#[test]
fn saving_a_book_records_observed_metadata_once_per_change() {
    let (_dir, mut store) = make_store();
    let original = book("book", "Old");
    store.save_book(&original).unwrap();
    let mut later = original.clone();
    later.observed_at = at(5.0);
    store.save_book(&later).unwrap(); // Same substance: nothing written.
    let mut renamed = original.clone();
    renamed.title = "New".into();
    renamed.observed_at = at(10.0);
    store.save_book(&renamed).unwrap();

    let archive = store.archive().unwrap();
    assert_eq!(archive.books, vec![renamed.clone()]);
    let observed: Vec<&AuditEvent> = archive
        .events
        .iter()
        .filter(|e| e.kind == "bookMetadataObserved")
        .collect();
    assert_eq!(observed.len(), 2);
    assert_eq!(
        observed[0].detail,
        String::from_utf8(codec::encode(&serde_json::json!({ "current": original })).unwrap())
            .unwrap()
    );
    let detail: serde_json::Value = serde_json::from_str(&observed[1].detail).unwrap();
    assert_eq!(detail["previous"]["title"], "Old");
    assert_eq!(detail["current"]["title"], "New");
    assert_eq!(observed[1].book_id.as_deref(), Some("book"));
    assert_eq!(observed[1].date, at(10.0));
}

#[test]
fn a_database_this_code_created_reopens_with_the_macs_schema() {
    let directory = temp();
    let path = directory.path().join("nested").join("history.sqlite");
    let mut store = ReadingStore::open(&path).unwrap();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_interval(&interval(
            "original",
            "s",
            "book",
            0.0,
            100.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    store
        .correct(&correction(
            "c",
            &["original"],
            vec![interval(
                "r",
                "s",
                "book",
                0.0,
                60.0,
                ReadingMode::Automatic,
            )],
            "trim",
        ))
        .unwrap();
    store
        .append_event(&event("e", at(1.0), "synthetic", "detail"))
        .unwrap();
    store
        .append_progress(&progress("p", "book", at(2.0), "synthetic"))
        .unwrap();
    let before = store.archive().unwrap();
    drop(store);

    let mut reopened = ReadingStore::open(&path).unwrap();
    assert!(same_history(&reopened.archive().unwrap(), &before));
    assert_eq!(ids(&reopened.effective_intervals().unwrap()), ["r"]);
    drop(reopened);

    let raw = rusqlite::Connection::open(&path).unwrap();
    let version: i64 = raw
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 1);
    let mode: String = raw
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let mut names: Vec<String> = raw
        .prepare("SELECT name FROM sqlite_master WHERE type IN ('table', 'index') AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "books",
            "corrections",
            "events",
            "events_session",
            "goals",
            "intervals",
            "intervals_session",
            "intervals_time",
            "merges",
            "progress"
        ]
    );
    let (kind, payload, start): (String, String, f64) = raw
        .query_row(
            "SELECT typeof(payload), payload, start FROM intervals WHERE id = 'original'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(kind, "text");
    assert_eq!(start, T0);
    let json = String::from_utf8(STANDARD.decode(payload).unwrap()).unwrap();
    assert!(json.starts_with(r#"{"bookID":"book","disposition":"credited","duration":100.0,"end":1700000100000.0,"id":"original""#), "{json}");
    let event_columns: (String, String) = raw
        .query_row(
            "SELECT book_id, session_id FROM events WHERE id = 'e'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(event_columns, (String::new(), String::new()));
}

#[test]
fn a_newer_schema_is_refused() {
    let directory = temp();
    let path = directory.path().join("history.sqlite");
    drop(ReadingStore::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA user_version = 2")
        .unwrap();
    assert_eq!(
        ReadingStore::open(&path).err(),
        Some(ReadingStoreError::InvalidData(
            "database schema is newer than this application".into()
        ))
    );
}

#[test]
fn backup_restore_round_trips_and_rejects_damage_without_changing_live_history() {
    let (directory, mut store) = make_store();
    store.save_book(&book("kept", "Kept")).unwrap();
    store
        .append_interval(&interval(
            "original",
            "s",
            "kept",
            0.0,
            100.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    store
        .correct(&correction(
            "c",
            &["original"],
            vec![interval(
                "r",
                "s",
                "kept",
                0.0,
                60.0,
                ReadingMode::Automatic,
            )],
            "trim",
        ))
        .unwrap();
    let mut turn = event("turn", at(60.0), "pageTurn", "Observed");
    turn.book_id = Some("kept".into());
    turn.session_id = Some("s".into());
    turn.page_turn = Some(page_turn(1, 2));
    store.append_event(&turn).unwrap();
    let at_backup = store.archive().unwrap();
    let backup = directory.path().join("backups").join("backup.sqlite");
    store.backup(&backup).unwrap();
    store.backup(&backup).unwrap(); // Replaces an existing backup.

    store.save_book(&book("later", "Later")).unwrap();
    store
        .append_interval(&interval(
            "later",
            "later",
            "later",
            200.0,
            260.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    store.restore(&backup).unwrap();
    assert!(same_history(&store.archive().unwrap(), &at_backup));
    assert_eq!(ids(&store.effective_intervals().unwrap()), ["r"]);
    // The caches were rebuilt: an interval where "later" was is accepted again.
    store.save_book(&book("later", "Later")).unwrap();
    store
        .append_interval(&interval(
            "again",
            "again",
            "later",
            200.0,
            260.0,
            ReadingMode::Automatic,
        ))
        .unwrap();

    let damaged = directory.path().join("damaged.sqlite");
    std::fs::write(&damaged, "not sqlite").unwrap();
    let before = store.archive().unwrap();
    assert!(store.restore(&damaged).is_err());
    assert!(store
        .restore(directory.path().join("missing.sqlite"))
        .is_err());
    assert!(same_history(&store.archive().unwrap(), &before));

    // The backup is an ordinary rollback-journal database another store can open.
    let raw = rusqlite::Connection::open(&backup).unwrap();
    let mode: String = raw
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    drop(raw);
    let (snapshot, effective) = ReadingStore::read_snapshot(&backup).unwrap();
    assert!(same_history(&snapshot, &at_backup));
    assert_eq!(ids(&effective), ["r"]);
}

#[test]
fn restore_refuses_a_backup_from_another_schema_version() {
    let (directory, mut store) = make_store();
    store.save_book(&book("kept", "Kept")).unwrap();
    let backup = directory.path().join("backup.sqlite");
    store.backup(&backup).unwrap();
    rusqlite::Connection::open(&backup)
        .unwrap()
        .execute_batch("PRAGMA user_version = 7")
        .unwrap();
    assert_eq!(
        store.restore(&backup).unwrap_err(),
        ReadingStoreError::InvalidData("unsupported backup schema version 7".into())
    );
}

#[test]
fn backup_and_export_reject_live_database_aliases() {
    let directory = temp();
    let database = directory.path().join("history.sqlite");
    let mut store = ReadingStore::open(&database).unwrap();
    store.save_book(&book("book", "Synthetic")).unwrap();
    assert!(is_invalid(store.backup(&database)));
    assert!(is_invalid(store.export_json(&database)));
    let mut wal = database.clone().into_os_string();
    wal.push("-wal");
    assert!(is_invalid(store.export_json(std::path::PathBuf::from(wal))));
    assert!(is_invalid(
        store.backup(directory.path().join(".").join("HISTORY.sqlite"))
    ));
    assert!(is_invalid(store.restore(&database)));

    let hardlink = directory.path().join("database-hardlink");
    std::fs::hard_link(&database, &hardlink).unwrap();
    assert_eq!(
        store.backup(&hardlink).unwrap_err(),
        ReadingStoreError::InvalidData("output path resolves to the live database".into())
    );

    #[cfg(windows)]
    let linked =
        std::os::windows::fs::symlink_file(&database, directory.path().join("database-alias"));
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&database, directory.path().join("database-alias"));
    // Creating a symbolic link needs Developer Mode or elevation on Windows.
    if linked.is_ok() {
        assert!(is_invalid(
            store.backup(directory.path().join("database-alias"))
        ));
    }
    // The live journal is untouched.
    assert_eq!(store.archive().unwrap().books.len(), 1);
}

#[test]
fn csv_includes_effective_history_and_audit_tables_with_the_macs_headers() {
    let (directory, mut store) = make_store();
    store.save_book(&book("book", "Comma, \"Quote\"")).unwrap();
    store
        .append_interval(&interval(
            "original",
            "s",
            "book",
            0.0,
            10.0,
            ReadingMode::Manual,
        ))
        .unwrap();
    let replacement = interval("replacement", "s", "book", 0.0, 5.0, ReadingMode::Manual);
    store
        .correct(&correction("c", &["original"], vec![replacement], "trim"))
        .unwrap();
    let mut observation = progress("p", "book", at(5.0), "synthetic");
    observation.page = Some(1);
    observation.fraction = Some(0.25);
    store.append_progress(&observation).unwrap();
    store
        .set_goal(&GoalChange {
            id: "g".into(),
            effective_day: "2025-01-01".into(),
            minutes: 20.0,
            pages: Some(30.0),
            created_at: at(0.0),
            primary_unit: Some(DailyGoalUnit::Pages),
        })
        .unwrap();
    let csv = directory.path().join("csv");
    store.export_csv(&csv).unwrap();
    let read = |name: &str| std::fs::read_to_string(csv.join(name)).unwrap();

    let effective = read("effective_intervals.csv");
    assert!(effective.contains("replacement"));
    assert!(!effective.contains("original,"));
    let intervals = read("intervals.csv");
    assert_eq!(
        intervals,
        "id,session_id,book_id,start,end,duration_seconds,timezone,mode,disposition,audio_session_id\n\
         original,s,book,2023-11-14T22:13:20Z,2023-11-14T22:13:30Z,10.0,UTC,manual,credited,\n"
    );
    assert_eq!(
        read("books.csv"),
        "id,title,author,source,observed_at,cover_path,cover_source,tracking_excluded,sharing_excluded,format,audio_file_name\n\
         book,\"Comma, \"\"Quote\"\"\",,manual,2023-11-14T22:13:20Z,,,false,false,text,\n"
    );
    assert_eq!(read("goals.csv"), "id,effective_day,minutes,pages,primary_unit,created_at\ng,2025-01-01,20.0,30.0,pages,2023-11-14T22:13:20Z\n");
    assert!(read("corrections.csv")
        .starts_with("id,created_at,original_interval_ids,replacement_interval_ids,reason\nc,2023-11-14T22:30:00Z,original,replacement,trim\n"));
    assert!(read("events.csv").starts_with(
        "id,date,kind,book_id,session_id,detail,from_page,to_page,pages_read,visible_pages,layout_signature,finished_at,\
         completion_source,completion_imported,rating_state,rating_value,adjustment_pages,adjustment_recorded_at,adjustment_reason,\
         annual_goal_year,annual_goal_state,annual_goal_books,review_state,review_text,started_at\n"
    ));
    assert_eq!(
        read("progress.csv"),
        "id,book_id,observed_at,page,total_pages,fraction,location,source,reliable,content_position_seconds,content_duration_seconds,session_id\n\
         p,book,2023-11-14T22:13:25Z,1,,0.25,,synthetic,true,,,\n"
    );
}

#[test]
fn audiobook_save_is_atomic_and_leaves_no_phantom_time() {
    let (_dir, mut store) = make_store();
    let mut audiobook = book("audio", "Listening");
    audiobook.format = Some(BookFormat::Audiobook);
    audiobook.audio_file_name = Some("audio.m4b".into());
    let mut listening = interval("listen", "ls", "audio", 0.0, 60.0, ReadingMode::Manual);
    listening.audio_session_id = Some("ls".into());
    let mut position = progress("pos", "audio", at(60.0), "manual-audio");
    position.session_id = Some("ls".into());
    position.audio = Some(AudiobookProgress {
        position_seconds: 30.0,
        duration_seconds: 600.0,
    });
    position.fraction = Some(0.5); // Disagrees with the audio position: invalid.
    assert!(is_invalid(store.save_audiobook(
        &audiobook,
        &position,
        Some(&listening)
    )));
    assert!(store.archive().unwrap().books.is_empty());
    assert!(store.effective_intervals().unwrap().is_empty());

    position.fraction = Some(0.05);
    store
        .save_audiobook(&audiobook, &position, Some(&listening))
        .unwrap();
    let archive = store.archive().unwrap();
    assert_eq!(ids(&store.effective_intervals().unwrap()), ["listen"]);
    assert!(archive
        .events
        .iter()
        .any(|e| e.kind == "manualAddition" && e.session_id.as_deref() == Some("ls")));
    let mut text = book("text", "Text");
    text.audio_file_name = Some("x.m4b".into());
    assert!(is_invalid(store.save_book(&text)));
}

#[test]
fn reading_goal_settings_save_together_or_not_at_all() {
    let (_dir, mut store) = make_store();
    let daily = GoalChange {
        id: "daily".into(),
        effective_day: "2025-01-01".into(),
        minutes: 20.0,
        pages: None,
        created_at: at(0.0),
        primary_unit: None,
    };
    let mut annual = event("annual", at(0.0), "annualGoalChanged", "");
    annual.annual_goal = Some(AnnualGoalEvidence {
        year: 2025,
        books: Some(10_001),
    });
    assert!(is_invalid(store.set_reading_goals(
        Some(&daily),
        Some(&annual),
        None
    )));
    assert!(store.archive().unwrap().goals.is_empty());

    annual.annual_goal = Some(AnnualGoalEvidence {
        year: 2025,
        books: Some(24),
    });
    let bad_zone = event(
        "zone",
        at(0.0),
        "calendarTimezoneChanged",
        "Nowhere/Special",
    );
    assert_eq!(
        store
            .set_reading_goals(Some(&daily), Some(&annual), Some(&bad_zone))
            .unwrap_err(),
        ReadingStoreError::InvalidData("calendar settings require a valid time zone".into())
    );
    let zone = event("zone", at(0.0), "calendarTimezoneChanged", "Europe/London");
    store
        .set_reading_goals(Some(&daily), Some(&annual), Some(&zone))
        .unwrap();
    let archive = store.archive().unwrap();
    assert_eq!(archive.goals.len(), 1);
    assert_eq!(archive.events.len(), 2);
    assert!(is_invalid(store.set_reading_goals(None, Some(&zone), None)));
}

#[test]
fn merges_need_two_known_books_and_leave_with_either() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("a", "A")).unwrap();
    store.save_book(&book("b", "B")).unwrap();
    let merge = |source: &str, target: &str| BookMerge {
        id: new_id(),
        source_id: source.into(),
        target_id: target.into(),
        active: true,
        date: at(0.0),
    };
    assert!(is_invalid(store.merge(&merge("a", "a"))));
    assert_eq!(
        store.merge(&merge("a", "zzz")).unwrap_err(),
        ReadingStoreError::InvalidData("merge refers to an unknown book".into())
    );
    store.merge(&merge("a", "b")).unwrap();
    assert_eq!(store.archive().unwrap().merges.len(), 1);
    store.delete_book("b").unwrap();
    assert!(store.archive().unwrap().merges.is_empty());
}

#[test]
fn delete_all_empties_every_table() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_interval(&interval(
            "one",
            "s",
            "book",
            0.0,
            10.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    store.delete_all().unwrap();
    let archive = store.archive().unwrap();
    assert!(archive.books.is_empty() && archive.intervals.is_empty() && archive.events.is_empty());
    assert!(store.effective_intervals().unwrap().is_empty());
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_interval(&interval(
            "one",
            "s",
            "book",
            0.0,
            10.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
}

#[test]
fn snapshots_read_the_same_journal_as_the_store() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    store
        .append_interval(&interval(
            "one",
            "s",
            "book",
            0.0,
            10.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    let (first, effective) = ReadingStore::read_snapshot(store.path()).unwrap();
    assert!(same_history(&first, &store.archive().unwrap()));
    assert_eq!(effective, store.effective_intervals().unwrap());
    store
        .append_interval(&interval(
            "two",
            "s",
            "book",
            10.0,
            20.0,
            ReadingMode::Automatic,
        ))
        .unwrap();
    let (second, effective) = ReadingStore::read_snapshot(store.path()).unwrap();
    assert_eq!(second.intervals.len(), 2);
    assert_eq!(ids(&effective), ["one", "two"]);
}

#[test]
fn static_validators_match_the_mac() {
    assert!(validation::valid_rating(None));
    assert!(validation::valid_rating(Some(4.75)));
    assert!(validation::valid_rating(Some(0.0)));
    assert!(!validation::valid_rating(Some(4.3)));
    assert!(!validation::valid_rating(Some(5.25)));
    assert!(!validation::valid_rating(Some(f64::NAN)));
    assert!(validation::is_day_key("2024-02-29"));
    assert!(
        validation::is_day_key("1500-02-29"),
        "Julian leap year before the Gregorian reform"
    );
    assert!(!validation::is_day_key("1582-10-10"));
    assert!(!validation::is_day_key("2023-02-29"));
    assert!(!validation::is_day_key("0000-01-01"));
    assert!(!validation::is_day_key("2024-13-01"));
    assert!(validation::valid_date(SwiftDate::from_unix(
        -2_208_988_800.0
    )));
    assert!(!validation::valid_date(SwiftDate::from_unix(
        7_258_118_401.0
    )));
    assert!(validation::valid_time_zone("UTC"));
    assert!(validation::valid_time_zone("Asia/Kolkata"));
    assert!(!validation::valid_time_zone(""));
    let mut sample = page_turn(1, 2);
    assert!(validation::valid_page_turn(&sample));
    sample.layout_signature = "bad\u{200B}".into();
    assert!(
        !validation::valid_page_turn(&sample),
        "format characters count as control characters"
    );
    let mut too_many = page_turn(1, 10);
    too_many.visible_pages = 2;
    assert!(!validation::valid_page_turn(&too_many));
    let mut completion = event("c", at(100.0), "bookCompleted", "");
    completion.book_id = Some("book".into());
    completion.completion = Some(BookCompletionEvidence {
        started_at: Some(at(10.0)),
        finished_at: Some(at(50.0)),
        source: " goodreads ".into(),
        imported: true,
    });
    validation::validate_event(&completion).unwrap();
    completion.completion.as_mut().unwrap().started_at = Some(at(60.0));
    assert!(validation::validate_event(&completion).is_err());
    completion.completion.as_mut().unwrap().started_at = None;
    completion.completion.as_mut().unwrap().finished_at = Some(at(101.0));
    assert!(validation::validate_event(&completion).is_err());
    let mut review = event("r", at(0.0), "bookReviewed", "");
    review.book_id = Some("book".into());
    review.review = Some(BookReviewEvidence { text: None });
    validation::validate_event(&review).unwrap();
    review.session_id = Some("s".into());
    assert_eq!(
        validation::validate_event(&review).unwrap_err(),
        ReadingStoreError::InvalidData("invalid book-review event r".into())
    );
    let untyped = event("u", at(0.0), "bookRated", "");
    assert_eq!(
        validation::validate_event(&untyped).unwrap_err(),
        ReadingStoreError::InvalidData("book-rating event u has no typed evidence".into())
    );
}
