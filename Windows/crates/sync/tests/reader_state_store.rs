//! Port of `Tests/BooksPlatformTests/ReaderStateStoreTests.swift`, with the store's backup,
//! stale-revision and recovery rules.

mod common;

use std::fs;

use common::{bytes, publication};
use serde_json::{json, Value};
use stillleaf_sync::validation::{self, MAXIMUM_LOCATOR_TEXT};
use stillleaf_sync::{ReaderStateError, ReaderStateStore};

#[test]
fn long_selection_uses_complete_dom_endpoints_and_bounded_preview() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("stillleaf-long-selection");
    let id = "a".repeat(64);
    let book = publication(&id, &["chapter.xhtml"], &["chapter.xhtml"]);
    let store = ReaderStateStore::new(&root);
    let start = json!({"cssSelector": "#passage", "textNodeIndex": 0, "charOffset": 0});
    let end = json!({"cssSelector": "#passage", "textNodeIndex": 0, "charOffset": 17_000});
    let locator = json!({"href": "chapter.xhtml", "locations": {"domRange": {"start": start, "end": end}, "domRangeIndexing": "text-nodes"}});
    let annotation = json!({"id": "long", "locator": locator, "quote": "x".repeat(MAXIMUM_LOCATOR_TEXT), "note": "Autosaved note", "color": "gold", "createdAt": "2026-09-24T12:00:00Z", "updatedAt": "2026-09-24T12:00:00Z"});
    let mut state = common::state(&id);
    state["revision"] = json!(1);
    state["annotations"] = json!([annotation]);
    let data = bytes(&state);
    assert!(validation::validate(&data, &book).is_ok());
    store.save(&data, &book).unwrap();
    assert_eq!(
        store.load(&book).unwrap(),
        Some(data.clone()),
        "Full selection endpoints survive persistence"
    );

    let mut invalid_locator = locator.clone();
    invalid_locator["text"] = json!({"highlight": "x".repeat(17_000)});
    let mut invalid_annotation = annotation.clone();
    invalid_annotation["locator"] = invalid_locator;
    state["annotations"] = json!([invalid_annotation]);
    state["revision"] = json!(2);
    assert!(store.save(&bytes(&state), &book).is_err());
    assert_eq!(
        store.load(&book).unwrap(),
        Some(data.clone()),
        "Invalid locator cannot corrupt the saved state"
    );

    let mut edited = annotation.clone();
    edited["note"] = json!("Subsequent autosave");
    state["annotations"] = json!([edited]);
    let updated = bytes(&state);
    store.save(&updated, &book).unwrap();
    assert_eq!(store.load(&book).unwrap(), Some(updated));

    // Pre-marker DOM-only annotations are accepted persisted state too.
    let mut legacy_end = end.clone();
    legacy_end["textNodeIndex"] = json!(1);
    let mut legacy = annotation.clone();
    legacy["locator"] = json!({"href": "chapter.xhtml", "locations": {"domRange": {"start": start, "end": legacy_end}}});
    state["annotations"] = json!([legacy]);
    state["revision"] = json!(3);
    let legacy_data = bytes(&state);
    store.save(&legacy_data, &book).unwrap();
    assert_eq!(
        store.load(&book).unwrap(),
        Some(legacy_data),
        "Unmarked all-child endpoints remain unchanged"
    );
}

fn revision_state(id: &str, revision: u64) -> Vec<u8> {
    let mut state = common::state(id);
    state["revision"] = json!(revision);
    bytes(&state)
}

#[test]
fn stale_revisions_are_refused_and_the_previous_state_is_kept_as_backup() {
    let temp = tempfile::tempdir().unwrap();
    let id = "b".repeat(64);
    let book = publication(&id, &["chapter.xhtml"], &["chapter.xhtml"]);
    let store = ReaderStateStore::new(temp.path().join("states"));
    assert_eq!(store.load(&book).unwrap(), None);
    store.save(&revision_state(&id, 2), &book).unwrap();
    assert!(matches!(
        store.save(&revision_state(&id, 1), &book),
        Err(ReaderStateError::StaleRevision)
    ));
    store.save(&revision_state(&id, 2), &book).unwrap();
    store.save(&revision_state(&id, 5), &book).unwrap();
    let primary = store.state_path(&book).unwrap();
    let backup = primary.with_file_name(format!("{id}.json.bak"));
    assert_eq!(fs::read(&backup).unwrap(), revision_state(&id, 2));

    // A damaged primary falls back to the backup, and is kept as evidence when replaced.
    fs::write(&primary, b"{damaged").unwrap();
    assert_eq!(store.load(&book).unwrap(), Some(revision_state(&id, 2)));
    store.save(&revision_state(&id, 6), &book).unwrap();
    assert_eq!(store.load(&book).unwrap(), Some(revision_state(&id, 6)));
    assert_eq!(
        fs::read(&backup).unwrap(),
        revision_state(&id, 2),
        "the valid backup is not overwritten"
    );
    let evidence: Vec<_> = fs::read_dir(primary.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".json.recovery-"))
        .collect();
    assert_eq!(evidence.len(), 1);
    assert_eq!(fs::read(evidence[0].path()).unwrap(), b"{damaged");

    // Both damaged: nothing loads and nothing is written over them.
    fs::write(&primary, b"bad").unwrap();
    fs::write(&backup, b"bad").unwrap();
    assert!(matches!(
        store.load(&book),
        Err(ReaderStateError::InvalidState)
    ));
    assert!(store.save(&revision_state(&id, 9), &book).is_err());
    assert_eq!(fs::read(&primary).unwrap(), b"bad");
}

#[test]
fn edition_ids_and_wrong_editions_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let store = ReaderStateStore::new(temp.path().join("states"));
    let escape = publication("../escape", &["chapter.xhtml"], &["chapter.xhtml"]);
    assert!(store.load(&escape).is_err());
    let book = publication(&"c".repeat(64), &["chapter.xhtml"], &["chapter.xhtml"]);
    let other: Value = common::state(&"d".repeat(64));
    assert!(store.save(&bytes(&other), &book).is_err());
    assert!(ReaderStateStore::new("relative").load(&book).is_err());
}

#[cfg(unix)]
#[test]
fn a_linked_folder_above_the_store_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, temp.path().join("link")).unwrap();
    let book = publication(&"c".repeat(64), &["chapter.xhtml"], &["chapter.xhtml"]);
    let store = ReaderStateStore::new(temp.path().join("link").join("states"));
    assert!(store.save(&revision_state(&book.id, 1), &book).is_err());
}
