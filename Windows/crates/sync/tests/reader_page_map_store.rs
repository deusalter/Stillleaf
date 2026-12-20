//! Port of `Tests/BooksPlatformTests/ReaderPageMapStoreTests.swift`.

mod common;

use std::fs;

use common::bytes;
use serde_json::json;
use stillleaf_epub::EpubPublication;
use stillleaf_sync::page_maps::MAXIMUM_MAPS;
use stillleaf_sync::ReaderPageMapStore;

const SPINE: [&str; 3] = ["one.xhtml", "two.xhtml", "three.xhtml"];

fn publication(id: &str) -> EpubPublication {
    common::publication(id, &SPINE, &SPINE)
}

fn book() -> EpubPublication {
    publication(&"c".repeat(64))
}

#[test]
fn finished_maps_return_newest_first_once_per_layout_and_bounded() {
    let temp = tempfile::tempdir().unwrap();
    let store = ReaderPageMapStore::new(temp.path().join("maps"));
    let book = book();
    assert!(store.load(&book).is_empty());
    assert!(store.record(
        &bytes(&json!({"key": "single", "counts": [3, 14, 1]})),
        &book
    ));
    assert!(store.record(
        &bytes(&json!({"key": "facing", "counts": [2, 7, 1]})),
        &book
    ));
    assert!(store.record(
        &bytes(&json!({"key": "single", "counts": [3, 15, 1]})),
        &book
    ));
    let maps = store.load(&book);
    assert_eq!(
        maps.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
        ["single", "facing"]
    );
    assert_eq!(
        maps[0].counts,
        [3, 15, 1],
        "A corrected layout replaces its entry"
    );
    for index in 0..20 {
        store.record(
            &bytes(&json!({"key": format!("layout-{index}"), "counts": [1, 1, 1]})),
            &book,
        );
    }
    assert_eq!(store.load(&book).len(), MAXIMUM_MAPS);
    assert!(
        store.load(&publication(&"d".repeat(64))).is_empty(),
        "Maps belong to one edition"
    );
    store.remove(&book);
    assert!(
        store.load(&book).is_empty(),
        "Removing a book forgets its maps"
    );
}

#[test]
fn malformed_maps_and_damaged_files_only_mean_counting_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("maps");
    let store = ReaderPageMapStore::new(&root);
    let book = book();
    for value in [
        json!({"key": "k", "counts": [1, 2]}),
        json!({"key": "k", "counts": [1, 0, 2]}),
        json!({"key": "k", "counts": [1, 2.5, 2]}),
        json!({"key": "k", "counts": [1, true, 2]}),
        json!({"key": "", "counts": [1, 2, 3]}),
        json!({"key": "k", "counts": [1, 2, 3], "position": 4}),
    ] {
        assert!(!store.record(&bytes(&value), &book), "{value}");
    }
    assert!(!store.record(b"not json", &book));
    assert!(!store.record(
        &bytes(&json!({"key": "k", "counts": [1, 2, 3]})),
        &publication("../escape")
    ));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join(format!("{}.json", book.id)), b"{broken").unwrap();
    assert!(store.load(&book).is_empty());
    assert!(
        store.record(&bytes(&json!({"key": "k", "counts": [1, 2, 3]})), &book),
        "A damaged cache is replaced"
    );
}
