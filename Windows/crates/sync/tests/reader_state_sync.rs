//! `ReaderStateSync`: the record format and the merge rules.

mod common;

use std::collections::BTreeMap;

use common::{bytes, parse, publication};
use serde_json::{json, Value};
use stillleaf_core::SwiftDate;
use stillleaf_epub::EpubPublication;
use stillleaf_sync::reader_sync::{contents, merge};
use stillleaf_sync::{iso8601, ReaderRecord};

fn book() -> EpubPublication {
    publication(&"e".repeat(64), &["chapter.xhtml"], &["chapter.xhtml"])
}

fn at(minutes: f64) -> SwiftDate {
    SwiftDate::from_unix(1_790_000_000.0 + minutes * 60.0)
}

fn stamp(minutes: f64) -> String {
    iso8601::format(at(minutes))
}

fn locator(progression: f64) -> Value {
    json!({"href": "chapter.xhtml", "locations": {"progression": progression}})
}

fn state(
    revision: u64,
    position: f64,
    bookmarks: Value,
    annotations: Value,
    theme: &str,
) -> Vec<u8> {
    bytes(&json!({
        "schemaVersion": 1, "editionId": "e".repeat(64), "revision": revision, "position": locator(position),
        "preferences": {"theme": theme, "fontFamily": "serif", "fontSize": 1.2, "lineHeight": 1.6, "measure": 68},
        "bookmarks": bookmarks, "annotations": annotations
    }))
}

fn bookmark(id: &str, created: f64) -> Value {
    json!({"id": id, "locator": locator(0.1), "createdAt": stamp(created)})
}

fn note(id: &str, text: &str, created: f64, updated: f64) -> Value {
    json!({"id": id, "locator": locator(0.2), "quote": "q", "note": text, "createdAt": stamp(created), "updatedAt": stamp(updated)})
}

fn record(state: Vec<u8>, position_at: Option<f64>) -> ReaderRecord {
    ReaderRecord::new("e".repeat(64), state, position_at.map(at))
}

fn ids(state: &[u8], key: &str) -> Vec<String> {
    parse(state)[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn records_round_trip_with_iso_dates_in_milliseconds() {
    let mut original = record(state(3, 0.25, json!([]), json!([]), "paper"), Some(20.5));
    original.removed_bookmarks.insert("b1".into(), at(30.0));
    let encoded = original.encoded().unwrap();
    let document = parse(&encoded);
    assert_eq!(document["version"], json!(1));
    assert_eq!(document["positionAt"], json!("2026-09-21T14:33:50.000Z"));
    assert_eq!(document["removedBookmarks"]["b1"], json!(stamp(30.0)));
    assert_eq!(document["removedAnnotations"], json!({}));
    let text = String::from_utf8(encoded.clone()).unwrap();
    assert!(
        text.starts_with(r#"{"editionId":"#),
        "keys are sorted: {text}"
    );
    let decoded = ReaderRecord::decode(&encoded).unwrap();
    assert_eq!(decoded, original);

    // A record from a Mac, dates without fractions, a null place time and an unparseable removal.
    let mac = json!({"version": 1, "editionId": "e".repeat(64), "state": parse(&original.state), "positionAt": null,
                     "removedBookmarks": {"x": "2026-09-24T12:00:00Z", "y": "soon"}, "removedAnnotations": {"z": 5}});
    let decoded = ReaderRecord::decode(&bytes(&mac)).unwrap();
    assert_eq!(decoded.position_at, None);
    assert_eq!(decoded.removed_bookmarks.keys().collect::<Vec<_>>(), ["x"]);
    assert!(decoded.removed_annotations.is_empty());
    for bad in [
        json!({"version": 2, "editionId": "e", "state": {}}),
        json!({"version": 1, "state": {}}),
        json!([]),
    ] {
        assert!(ReaderRecord::decode(&bytes(&bad)).is_err(), "{bad}");
    }
}

#[test]
fn the_place_follows_the_newest_reading_and_appearance_stays() {
    let local = record(state(3, 0.25, json!([]), json!([]), "paper"), Some(20.0));
    let remote = record(state(8, 0.6, json!([]), json!([]), "night"), Some(50.0));
    let merged = merge(Some(&local), std::slice::from_ref(&remote), &book()).unwrap();
    assert!(merged.changed);
    let result = parse(&merged.record.state);
    assert_eq!(result["position"]["locations"]["progression"], json!(0.6));
    assert_eq!(result["preferences"]["theme"], json!("paper"));
    assert_eq!(
        result["revision"],
        json!(9),
        "above every revision seen, written as an integer"
    );
    assert_eq!(merged.record.position_at, Some(at(50.0)));

    // An older place does not pull a newer one back, and with nothing else new nothing changes.
    let newer_local = record(state(10, 0.8, json!([]), json!([]), "paper"), Some(60.0));
    let unchanged = merge(Some(&newer_local), &[remote], &book()).unwrap();
    assert!(!unchanged.changed);
    assert_eq!(parse(&unchanged.record.state)["revision"], json!(10));
    assert_eq!(unchanged.record.position_at, Some(at(60.0)));
}

#[test]
fn bookmarks_and_highlights_merge_by_id_with_removals_and_newer_edits() {
    let local = record(
        state(
            3,
            0.25,
            json!([bookmark("b1", 5.0)]),
            json!([note("n1", "first", 6.0, 6.0), note("n2", "keep", 7.0, 7.0)]),
            "paper",
        ),
        Some(20.0),
    );
    let mut remote = record(
        state(
            8,
            0.25,
            json!([bookmark("b2", 40.0)]),
            json!([note("n1", "second", 6.0, 45.0)]),
            "paper",
        ),
        Some(20.0),
    );
    remote.removed_bookmarks.insert("b1".into(), at(51.0));
    remote.removed_annotations.insert("n2".into(), at(51.0));
    let merged = merge(Some(&local), &[remote], &book()).unwrap();
    assert_eq!(ids(&merged.record.state, "bookmarks"), ["b2"]);
    assert_eq!(ids(&merged.record.state, "annotations"), ["n1"]);
    assert_eq!(
        parse(&merged.record.state)["annotations"][0]["note"],
        json!("second")
    );
    assert_eq!(merged.record.removed_bookmarks.get("b1"), Some(&at(51.0)));

    // A highlight edited after its removal elsewhere survives the removal.
    let mut later = record(
        state(
            9,
            0.25,
            json!([]),
            json!([note("n3", "late", 1.0, 60.0)]),
            "paper",
        ),
        None,
    );
    later.removed_annotations = BTreeMap::from([("n3".to_owned(), at(55.0))]);
    let kept = merge(None, &[later], &book()).unwrap();
    assert_eq!(ids(&kept.record.state, "annotations"), ["n3"]);
}

#[test]
fn a_device_without_state_starts_from_the_copy_read_last_and_invalid_copies_are_ignored() {
    let older = record(state(2, 0.1, json!([]), json!([]), "paper"), Some(10.0));
    let newer = record(state(4, 0.7, json!([]), json!([]), "dusk"), Some(30.0));
    let mut foreign = record(state(9, 0.9, json!([]), json!([]), "paper"), Some(90.0));
    foreign.edition_id = "f".repeat(64);
    let broken = record(b"{\"schemaVersion\":2}".to_vec(), Some(99.0));
    let merged = merge(
        None,
        &[older, newer, foreign.clone(), broken.clone()],
        &book(),
    )
    .unwrap();
    let result = parse(&merged.record.state);
    assert_eq!(result["position"]["locations"]["progression"], json!(0.7));
    assert_eq!(result["preferences"]["theme"], json!("dusk"));
    assert_eq!(result["revision"], json!(5));
    assert!(merged.changed);
    assert!(merge(None, &[foreign, broken], &book()).is_none());
    assert!(merge(None, &[], &book()).is_none());
}

#[test]
fn merged_lists_keep_the_readers_limit() {
    let many: Vec<Value> = (0..1500).map(|i| bookmark(&format!("l{i}"), 1.0)).collect();
    let more: Vec<Value> = (0..1500).map(|i| bookmark(&format!("r{i}"), 1.0)).collect();
    let local = record(
        state(1, 0.1, Value::Array(many), json!([]), "paper"),
        Some(1.0),
    );
    let remote = record(
        state(1, 0.1, Value::Array(more), json!([]), "paper"),
        Some(1.0),
    );
    let merged = merge(Some(&local), &[remote], &book()).unwrap();
    let kept = ids(&merged.record.state, "bookmarks");
    assert_eq!(kept.len(), 2000);
    assert_eq!(kept[0], "l0");
    assert_eq!(kept[1999], "r499", "the oldest are kept");
}

#[test]
fn contents_lists_ids_and_the_place_as_comparable_text() {
    let data = state(
        1,
        0.5,
        json!([bookmark("b", 1.0)]),
        json!([note("n", "x", 1.0, 1.0)]),
        "paper",
    );
    let found = contents(&data).unwrap();
    assert_eq!(found.bookmarks.into_iter().collect::<Vec<_>>(), ["b"]);
    assert_eq!(found.annotations.into_iter().collect::<Vec<_>>(), ["n"]);
    assert_eq!(
        found.position.as_deref(),
        Some(r#"{"href":"chapter.xhtml","locations":{"progression":0.5}}"#)
    );
    assert!(contents(b"[]").is_none());
}
