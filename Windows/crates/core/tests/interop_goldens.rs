//! The Mac's own store wrote these files (`scripts/interop-goldens.swift`); Windows must read every row to
//! the same values, write values the Mac reads back unchanged, and restore the Mac's backup.

use std::path::PathBuf;

use serde_json::Value;
use stillleaf_core::{
    codec, AuditEvent, BookMerge, BookRecord, GoalChange, HistoryArchive, IntervalCorrection,
    ProgressObservation, ReadingInterval, ReadingStore, SyncTombstones,
};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../Tests/Fixtures/interop")
        .join(name)
}

/// JSON equality with numbers compared as the doubles both sides decode them to, bit for bit.
fn same(lhs: &Value, rhs: &Value) -> bool {
    match (lhs, rhs) {
        (Value::Number(a), Value::Number(b)) => {
            a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
        }
        _ => lhs == rhs,
    }
}

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(swift: &str) -> (Value, Value) {
    let row: T = codec::decode(swift.as_bytes()).unwrap_or_else(|e| panic!("decode {swift}: {e}"));
    let rust = codec::encode(&row).unwrap();
    (
        serde_json::from_str(swift).unwrap(),
        serde_json::from_slice(&rust).unwrap(),
    )
}

#[test]
fn every_row_round_trips_to_the_values_the_mac_compares() {
    let canonical: std::collections::BTreeMap<String, String> =
        serde_json::from_slice(&std::fs::read(fixture("canonical.json")).unwrap()).unwrap();
    assert!(
        canonical.len() >= 20,
        "expected the full golden set, found {}",
        canonical.len()
    );
    for (key, swift) in &canonical {
        let table = key.split('/').next().unwrap();
        let (mac, windows) = match table {
            "books" => round_trip::<BookRecord>(swift),
            "intervals" => round_trip::<ReadingInterval>(swift),
            "corrections" => round_trip::<IntervalCorrection>(swift),
            "goals" => round_trip::<GoalChange>(swift),
            "events" => round_trip::<AuditEvent>(swift),
            "progress" => round_trip::<ProgressObservation>(swift),
            "merges" => round_trip::<BookMerge>(swift),
            other => panic!("unknown table {other}"),
        };
        assert!(
            same(&mac, &windows),
            "{key}\nmac:     {mac}\nwindows: {windows}"
        );
    }
}

#[test]
fn the_mac_export_imports_and_exports_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = ReadingStore::open(dir.path().join("history.sqlite")).unwrap();
    store.import_json(fixture("archive.json")).unwrap();
    // Importing the same export again is a no-op, not a conflict.
    store.import_json(fixture("archive.json")).unwrap();
    let mac: HistoryArchive =
        codec::decode(&std::fs::read(fixture("archive.json")).unwrap()).unwrap();
    let mut windows = store.archive().unwrap();
    windows.exported_at = mac.exported_at;
    assert_eq!(windows, mac);
    // And what Windows exports decodes to the same rows again.
    let out = dir.path().join("export.json");
    store.export_json(&out).unwrap();
    let mut again: HistoryArchive = codec::decode(&std::fs::read(&out).unwrap()).unwrap();
    again.exported_at = mac.exported_at;
    assert_eq!(again, mac);
}

#[test]
fn the_mac_backup_restores_to_the_same_journal() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = ReadingStore::open(dir.path().join("history.sqlite")).unwrap();
    store.restore(fixture("history.sqlite")).unwrap();
    let mac: HistoryArchive =
        codec::decode(&std::fs::read(fixture("archive.json")).unwrap()).unwrap();
    let mut restored = store.archive().unwrap();
    restored.exported_at = mac.exported_at;
    assert_eq!(restored, mac);
    assert_eq!(
        store.effective_intervals().unwrap().len(),
        6,
        "the split correction applies on Windows too"
    );
}

#[test]
fn tombstones_round_trip() {
    let swift = std::fs::read_to_string(fixture("tombstones.json")).unwrap();
    let (mac, windows) = round_trip::<SyncTombstones>(&swift);
    assert!(same(&mac, &windows), "mac: {mac}\nwindows: {windows}");
}
