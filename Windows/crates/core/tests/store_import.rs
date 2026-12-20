//! JSON import/export, canonical date equality, and legacy rows
//! (`BooksCoreTests.swift`, `LegacyReadingHistoryTests.swift`).

mod store_common;

use base64::{engine::general_purpose::STANDARD, Engine};
use stillleaf_core::*;
use store_common::*;

#[test]
fn import_is_duplicate_safe_and_an_invalid_archive_is_atomic() {
    let (directory, mut source) = make_store();
    source.save_book(&book("book", "Comma, \"Quote\"")).unwrap();
    source
        .append_interval(&interval(
            "one",
            "s",
            "book",
            0.0,
            10.0,
            ReadingMode::Imported,
        ))
        .unwrap();
    let export = directory.path().join("history.json");
    source.export_json(&export).unwrap();

    let (_other, mut destination) = make_store();
    destination.import_json(&export).unwrap();
    let once = destination.archive().unwrap();
    destination.import_json(&export).unwrap();
    assert!(same_history(&destination.archive().unwrap(), &once));

    let mut bad = archive();
    bad.books = vec![book("new", "New")];
    bad.intervals = vec![
        interval("bad1", "x", "new", 20.0, 30.0, ReadingMode::Imported),
        interval("bad2", "y", "new", 25.0, 35.0, ReadingMode::Imported),
    ];
    let bad_url = directory.path().join("bad.json");
    write_archive(&bad_url, &bad);
    assert!(is_invalid(destination.import_json(&bad_url)));
    assert!(same_history(&destination.archive().unwrap(), &once));

    // Time that overlaps what is already here refuses the whole file too.
    let mut clash = archive();
    clash.books = vec![book("new", "New")];
    clash.intervals = vec![interval(
        "clash",
        "c",
        "new",
        5.0,
        15.0,
        ReadingMode::Imported,
    )];
    write_archive(&bad_url, &clash);
    assert_eq!(
        destination.import_json(&bad_url).unwrap_err(),
        ReadingStoreError::InvalidData("intervals one and clash overlap".into())
    );
    assert!(same_history(&destination.archive().unwrap(), &once));

    std::fs::write(&bad_url, r#"{"version":2}"#).unwrap();
    assert!(matches!(
        destination.import_json(&bad_url),
        Err(ReadingStoreError::Json(_))
    ));
    let mut future = archive();
    future.version = 2;
    write_archive(&bad_url, &future);
    assert_eq!(
        destination.import_json(&bad_url).unwrap_err(),
        ReadingStoreError::InvalidData("unsupported archive version 2".into())
    );
}

#[test]
fn import_merges_newest_book_metadata_and_remains_idempotent() {
    let (directory, mut store) = make_store();
    store
        .save_book(&BookRecord::new("book", "Old", "manual", at(0.0)))
        .unwrap();
    let mut imported = archive();
    imported.exported_at = at(20.0);
    imported.books = vec![BookRecord::new("book", "New", "catalog", at(10.0))];
    let url = directory.path().join("metadata.json");
    write_archive(&url, &imported);
    store.import_json(&url).unwrap();
    let once = store.archive().unwrap();
    assert_eq!(once.books[0].title, "New");
    assert_eq!(
        once.events
            .iter()
            .filter(|e| e.kind == "bookMetadataObserved")
            .count(),
        2
    );
    store.import_json(&url).unwrap();
    assert!(same_history(&store.archive().unwrap(), &once));

    // Older metadata is ignored; different metadata at the same moment is a conflict.
    imported.books = vec![BookRecord::new("book", "Ancient", "catalog", at(5.0))];
    write_archive(&url, &imported);
    store.import_json(&url).unwrap();
    assert_eq!(store.archive().unwrap().books[0].title, "New");
    imported.books = vec![BookRecord::new("book", "Rival", "catalog", at(10.0))];
    write_archive(&url, &imported);
    assert_eq!(
        store.import_json(&url).unwrap_err(),
        ReadingStoreError::Conflict(
            "book id book has conflicting metadata at the same observation time".into()
        )
    );
}

#[test]
fn point_and_inflated_duration_imports_reject_atomically() {
    let (directory, mut store) = make_store();
    store.save_book(&book("kept", "Kept")).unwrap();
    let before = store.archive().unwrap();
    let mut point = interval("point", "point", "bad", 0.0, 0.0, ReadingMode::Imported);
    point.duration = 1.0;
    let mut inflated = interval(
        "inflated",
        "inflated",
        "bad",
        0.0,
        10.0,
        ReadingMode::Imported,
    );
    inflated.duration = 30.0;
    for bad in [point, inflated] {
        let mut file = archive();
        file.books = vec![book("bad", "Bad")];
        file.intervals = vec![bad.clone()];
        let url = directory.path().join(format!("{}.json", bad.id));
        write_archive(&url, &file);
        assert_eq!(
            store.import_json(&url).unwrap_err(),
            ReadingStoreError::InvalidData(format!("invalid interval {}", bad.id))
        );
        assert!(same_history(&store.archive().unwrap(), &before));
    }
}

/// `testFractionalDateDuplicatesAndJSONRoundTripAreCanonicallyIdempotent`.
#[test]
fn fractional_date_duplicates_and_json_round_trip_are_canonically_idempotent() {
    let (directory, mut store) = make_store();
    let failing = SwiftDate::from_unix(f64::from_bits(4_745_293_308_205_202_240));
    let failing_data = codec::encode(&failing).unwrap();
    let decoded: SwiftDate = codec::decode(&failing_data).unwrap();
    assert_ne!(
        failing, decoded,
        "a JSON round trip moves this date by an ulp"
    );
    assert_eq!(failing_data, codec::encode(&decoded).unwrap());

    store
        .save_book(&BookRecord::new("book", "Synthetic", "manual", failing))
        .unwrap();
    let base = failing.adding(100.0);
    for index in 0..12 {
        let date = if index == 0 {
            failing
        } else {
            base.adding(f64::from(index) * 2.0)
        };
        let event = event(
            &format!("fractional-event-{index}"),
            date,
            "synthetic",
            "fractional",
        );
        store.append_event(&event).unwrap();
        store.append_event(&event).unwrap();
        let interval = ReadingInterval {
            id: format!("fractional-interval-{index}"),
            session_id: format!("session-{index}"),
            book_id: "book".into(),
            start: date,
            end: date.adding(1.0000003),
            duration: 1.0,
            timezone_id: "UTC".into(),
            mode: ReadingMode::Imported,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        };
        store.append_interval(&interval).unwrap();
        store.append_interval(&interval).unwrap();
    }
    let span = |id: &str, session: &str, start: SwiftDate, end: SwiftDate, duration: f64| {
        ReadingInterval {
            id: id.into(),
            session_id: session.into(),
            book_id: "book".into(),
            start,
            end,
            duration,
            timezone_id: "UTC".into(),
            mode: ReadingMode::Imported,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        }
    };
    let correction_base = span(
        "correction-base",
        "correction",
        base.adding(200.0),
        base.adding(202.0),
        2.0,
    );
    let replacement = span(
        "correction-replacement",
        "correction",
        correction_base.start,
        correction_base.end,
        1.0,
    );
    store.append_interval(&correction_base).unwrap();
    let fix = IntervalCorrection {
        id: "fractional-correction".into(),
        created_at: failing,
        original_ids: vec![correction_base.id.clone()],
        replacements: vec![replacement],
        reason: "canonical replay".into(),
    };
    store.correct(&fix).unwrap();
    store.correct(&fix).unwrap();

    let tiny_start = base.adding(300.0);
    let tiny_boundary = tiny_start.adding(0.0004);
    let tiny_end = tiny_boundary.adding(0.0004);
    store
        .append_interval(&span(
            "tiny-first",
            "tiny-first",
            tiny_start,
            tiny_boundary,
            0.0004,
        ))
        .unwrap();
    store
        .append_interval(&span(
            "tiny-second",
            "tiny-second",
            tiny_boundary,
            tiny_end,
            0.0004,
        ))
        .unwrap();
    let persisted = store.archive().unwrap();
    assert_eq!(
        persisted
            .events
            .iter()
            .filter(|e| e.kind == "synthetic")
            .count(),
        12
    );
    assert_eq!(persisted.intervals.len(), 15);
    assert!(persisted.intervals.iter().all(|i| i.end > i.start));
    let first = persisted
        .intervals
        .iter()
        .find(|i| i.id == "tiny-first")
        .unwrap();
    let second = persisted
        .intervals
        .iter()
        .find(|i| i.id == "tiny-second")
        .unwrap();
    assert_eq!(first.end, second.start);

    let export = directory.path().join("fractional.json");
    store.export_json(&export).unwrap();
    let mut imported = open(&directory, "fractional.sqlite");
    imported.import_json(&export).unwrap();
    let once = imported.archive().unwrap();
    imported.import_json(&export).unwrap();
    assert!(same_history(&imported.archive().unwrap(), &once));
}

/// A date one ulp away in its JSON number is different content, so the same id conflicts.
#[test]
fn a_one_ulp_date_difference_is_a_same_id_conflict() {
    let (directory, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let original = interval("one", "s", "book", 0.0, 10.0, ReadingMode::Imported);
    store.append_interval(&original).unwrap();

    let mut nudged = original.clone();
    nudged.end =
        SwiftDate::from_json_millis(f64::from_bits(original.end.json_millis().to_bits() + 1));
    assert_ne!(
        codec::encode(&nudged).unwrap(),
        codec::encode(&original).unwrap()
    );
    assert!(nudged.end.since(original.end).abs() < 1e-6);

    let mut file = archive();
    file.books = vec![book("book", "Synthetic")];
    file.intervals = vec![nudged.clone()];
    let url = directory.path().join("nudged.json");
    write_archive(&url, &file);
    assert_eq!(
        store.import_json(&url).unwrap_err(),
        ReadingStoreError::Conflict("interval id one has different content".into())
    );
    assert_eq!(
        store.append_interval(&nudged).unwrap_err(),
        ReadingStoreError::Conflict("interval id one already exists".into())
    );
    let mut same_event = event("e", at(1.0), "synthetic", "x");
    store.append_event(&same_event).unwrap();
    same_event.date =
        SwiftDate::from_json_millis(f64::from_bits(same_event.date.json_millis().to_bits() + 1));
    assert_eq!(
        store.append_event(&same_event).unwrap_err(),
        ReadingStoreError::Conflict("events id e already exists".into())
    );

    // Sync never conflicts on an id it already has: the local row stands.
    let report = store
        .merge_synced(&file, &SyncTombstones::default())
        .unwrap();
    assert!(!report.changed_anything());
    assert_eq!(store.archive().unwrap().intervals, vec![original]);
}

fn legacy_fixture() -> HistoryArchive {
    let make = |id: &str, offset: f64, duration: f64, disposition: IntervalDisposition| {
        let mut row = interval(
            id,
            "legacy-session",
            "book",
            offset,
            offset + duration,
            ReadingMode::Automatic,
        );
        row.disposition = disposition;
        row
    };
    let mut file = archive();
    file.books = vec![BookRecord::new("book", "Legacy reading", "manual", at(0.0))];
    file.intervals = vec![
        make("original", 0.0, 600.0, IntervalDisposition::Credited),
        make("later", 600.0, 600.0, IntervalDisposition::Credited),
        make("excluded", 1200.0, 600.0, IntervalDisposition::Excluded),
    ];
    file.corrections = vec![IntervalCorrection {
        id: "correction".into(),
        created_at: at(0.0),
        original_ids: vec!["original".into()],
        replacements: vec![
            make("replacement", 0.0, 300.0, IntervalDisposition::Credited),
            make(
                "excluded-replacement",
                300.0,
                300.0,
                IntervalDisposition::Excluded,
            ),
        ],
        reason: "Keep explicit exclusion".into(),
    }];
    file
}

fn legacy_data<T: serde::Serialize>(value: &T) -> Vec<u8> {
    String::from_utf8(codec::encode(value).unwrap())
        .unwrap()
        .replace(r#""credited""#, r#""uncertain""#)
        .into_bytes()
}

fn assert_preserved_history(store: &mut ReadingStore) {
    let fixture = legacy_fixture();
    let mut intervals = store.effective_intervals().unwrap();
    let mut expected: Vec<ReadingInterval> = fixture.intervals[1..]
        .iter()
        .chain(fixture.corrections[0].replacements.iter())
        .cloned()
        .collect();
    intervals.sort_by(|a, b| a.id.cmp(&b.id));
    expected.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(intervals, expected);
    let total = |d: IntervalDisposition| {
        intervals
            .iter()
            .filter(|i| i.disposition == d)
            .map(|i| i.duration)
            .sum::<f64>()
    };
    assert_eq!(total(IntervalDisposition::Credited), 900.0);
    assert_eq!(total(IntervalDisposition::Excluded), 900.0);
    assert_eq!(
        store.archive().unwrap().corrections[0].original_ids,
        ["original"]
    );
}

#[test]
fn legacy_import_preserves_durations_and_excluded_corrections_and_is_idempotent() {
    let directory = temp();
    let url = directory.path().join("legacy.json");
    std::fs::write(&url, legacy_data(&legacy_fixture())).unwrap();
    let mut store = open(&directory, "history.sqlite");
    store.import_json(&url).unwrap();
    assert_preserved_history(&mut store);
    store.import_json(&url).unwrap();
    assert_eq!(store.archive().unwrap().intervals.len(), 3);
    assert_eq!(store.archive().unwrap().corrections.len(), 1);
    assert_preserved_history(&mut store);
    let export = directory.path().join("current.json");
    store.export_json(&export).unwrap();
    assert!(!std::fs::read_to_string(&export)
        .unwrap()
        .contains("uncertain"));
    let mut copy = open(&directory, "copy.sqlite");
    copy.import_json(&export).unwrap();
    assert_eq!(
        copy.effective_intervals().unwrap(),
        store.effective_intervals().unwrap()
    );
}

#[test]
fn existing_sqlite_rows_and_correction_payloads_decode_without_migration_or_data_loss() {
    let directory = temp();
    let database = directory.path().join("history.sqlite");
    let fixture = legacy_fixture();
    let export = directory.path().join("fixture.json");
    write_archive(&export, &fixture);
    {
        let mut store = ReadingStore::open(&database).unwrap();
        store.import_json(&export).unwrap();
    }
    {
        // Reproduce old on-disk payloads, including nested correction replacements.
        let raw = rusqlite::Connection::open(&database).unwrap();
        for row in &fixture.intervals {
            raw.execute(
                "UPDATE intervals SET payload = ? WHERE id = ?",
                [STANDARD.encode(legacy_data(row)), row.id.clone()],
            )
            .unwrap();
        }
        for row in &fixture.corrections {
            raw.execute(
                "UPDATE corrections SET payload = ? WHERE id = ?",
                [STANDARD.encode(legacy_data(row)), row.id.clone()],
            )
            .unwrap();
        }
    }
    let mut reopened = ReadingStore::open(&database).unwrap();
    assert_preserved_history(&mut reopened);
    // Importing the same legacy records into a legacy database compares decoded values rather
    // than reporting a false immutable-id conflict.
    std::fs::write(&export, legacy_data(&fixture)).unwrap();
    reopened.import_json(&export).unwrap();
    assert_preserved_history(&mut reopened);
}

#[test]
fn a_damaged_payload_is_invalid_data() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let path = store.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE books SET payload = '!!!' WHERE id = 'book'", [])
        .unwrap();
    assert_eq!(
        store.archive().unwrap_err(),
        ReadingStoreError::InvalidData("invalid payload in books".into())
    );
}

#[test]
fn encoded_archive_is_skipped_when_nothing_changed() {
    let (_dir, mut store) = make_store();
    store.save_book(&book("book", "Synthetic")).unwrap();
    let first = store.encoded_archive(None).unwrap().unwrap();
    assert!(store.encoded_archive(Some(&first)).unwrap().is_none());
    assert!(store.encoded_archive(Some(b"garbage")).unwrap().is_some());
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
    let second = store.encoded_archive(Some(&first)).unwrap().unwrap();
    let decoded = store.decode_archive(&second).unwrap();
    assert_eq!(decoded.intervals.len(), 1);
    let mut future: HistoryArchive = codec::decode(&second).unwrap();
    future.version = 2;
    assert_eq!(
        store
            .decode_archive(&codec::encode(&future).unwrap())
            .unwrap_err(),
        ReadingStoreError::InvalidData("unsupported archive version 2".into())
    );
}
