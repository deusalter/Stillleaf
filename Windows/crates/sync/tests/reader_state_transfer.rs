//! Port of `scripts/reader-state-transfer-smoke.swift`.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::{bytes, parse, publication};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stillleaf_sync::validation::MAXIMUM_BYTES;
use stillleaf_sync::{ImportDisposition, ReaderStateStore, ReaderStateTransfer};

fn id() -> String {
    "a".repeat(64)
}

fn state(revision: u64, note: &str) -> Vec<u8> {
    let locator = json!({"href": "chapter.xhtml", "locations": {"progression": 0.25}, "privateHostPath": "/synthetic/private"});
    bytes(&json!({
        "schemaVersion": 1, "editionId": id(), "revision": revision, "position": locator,
        "preferences": {"theme": "custom", "fontFamily": "literata", "fontSize": 1.2, "lineHeight": 1.6, "measure": 65, "scroll": true, "fontWeight": null, "textAlign": "start", "hyphens": null, "letterSpacing": 0.125, "wordSpacing": 0.75, "columns": "two", "contentWidth": 97.5, "sideMargin": 14.25, "immersive": true, "backgroundColor": "#aBcD12", "textColor": null},
        "bookmarks": [{"id": "bookmark", "locator": locator, "label": "Remember", "createdAt": "2026-09-24T12:00:00Z"}],
        "annotations": [{"id": "annotation", "locator": locator, "quote": "Synthetic quote", "note": note, "color": "gold", "createdAt": "2026-09-24T12:00:00Z", "updatedAt": "2026-09-24T12:00:00Z"}],
        "privateToken": "synthetic-secret"
    }))
}

#[test]
fn portable_export_import_conflicts_and_protection() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let book = publication(&id(), &["chapter.xhtml"], &["chapter.xhtml"]);
    let source_store = ReaderStateStore::new(dir.join("source"));
    let exporter = ReaderStateTransfer::new(&source_store);
    let file = dir.join("state.json");
    assert!(exporter.export(&book, &file).is_err(), "empty-state export");
    source_store
        .save(&state(2, "Portable personal note"), &book)
        .unwrap();
    let exported = exporter.export(&book, &file).unwrap();
    let exported_data = fs::read(&file).unwrap();
    assert_eq!(exported.sha256, hex::encode(Sha256::digest(&exported_data)));
    assert_eq!(exported.bytes, exported_data.len());
    let text = String::from_utf8(exported_data.clone()).unwrap();
    assert!(!text.contains("synthetic-secret") && !text.contains("/synthetic/private"));
    assert!(exporter.export(&book, &file).is_err(), "export overwrite");
    assert_eq!(fs::read(&file).unwrap(), exported_data);

    let destination_store = ReaderStateStore::new(dir.join("destination"));
    let importer = ReaderStateTransfer::new(&destination_store);
    let preview = importer.preview_import(&file, &book).unwrap();
    assert_eq!(preview.disposition, ImportDisposition::NewEditionState);
    assert_eq!(
        (preview.incoming_annotations, preview.incoming_bookmarks),
        (1, 1)
    );
    assert!(importer.apply(&preview, false).unwrap());
    let duplicate = importer.preview_import(&file, &book).unwrap();
    assert_eq!(duplicate.disposition, ImportDisposition::Identical);
    assert!(!importer.apply(&duplicate, false).unwrap());
    let restored = destination_store.load(&book).unwrap().unwrap();
    assert_eq!(restored, exported_data);
    let restored_prefs = parse(&restored)["preferences"].clone();
    assert_eq!(restored_prefs["scroll"], json!(true));
    assert!(restored_prefs["fontWeight"].is_null() && restored_prefs["hyphens"].is_null());
    assert_eq!(restored_prefs["textAlign"], json!("start"));
    assert_eq!(restored_prefs["columns"], json!("two"));
    assert_eq!(restored_prefs["letterSpacing"], json!(0.125));
    assert_eq!(restored_prefs["wordSpacing"], json!(0.75));
    assert_eq!(restored_prefs["theme"], json!("custom"));
    assert_eq!(restored_prefs["fontFamily"], json!("literata"));
    assert_eq!(restored_prefs["contentWidth"], json!(97.5));
    assert_eq!(restored_prefs["sideMargin"], json!(14.25));
    assert_eq!(restored_prefs["immersive"], json!(true));
    assert_eq!(restored_prefs["backgroundColor"], json!("#aBcD12"));
    assert!(restored_prefs["textColor"].is_null());

    let newer_file = dir.join("newer.json");
    fs::write(&newer_file, state(3, "Incoming changes")).unwrap();
    let newer = importer.preview_import(&newer_file, &book).unwrap();
    assert_eq!(newer.disposition, ImportDisposition::Replacement);
    assert_eq!(newer.local_revision, Some(2.0));
    assert!(
        importer.apply(&newer, false).is_err(),
        "unapproved replacement"
    );
    destination_store
        .save(&state(4, "Local changes after preview"), &book)
        .unwrap();
    assert!(
        importer.apply(&newer, true).is_err(),
        "changed local after preview"
    );
    let stale = importer.preview_import(&newer_file, &book).unwrap();
    assert_eq!(stale.disposition, ImportDisposition::Stale);
    assert!(
        importer.apply(&stale, true).is_err(),
        "stale replacement even explicit"
    );
    fs::write(&newer_file, state(5, "Reviewed replacement")).unwrap();
    let accepted = importer.preview_import(&newer_file, &book).unwrap();
    assert!(importer.apply(&accepted, true).unwrap());
    fs::write(&newer_file, state(5, "Different same-revision note")).unwrap();
    let equal_conflict = importer.preview_import(&newer_file, &book).unwrap();
    assert_eq!(equal_conflict.disposition, ImportDisposition::Replacement);
    assert!(
        importer.apply(&equal_conflict, false).is_err(),
        "equal-revision differing state without approval"
    );

    let before_invalid = destination_store.load(&book).unwrap().unwrap();
    let bad_file = dir.join("bad.json");
    let mut wrong: Value = parse(&before_invalid);
    wrong["editionId"] = json!("b".repeat(64));
    fs::write(&bad_file, bytes(&wrong)).unwrap();
    assert!(
        importer.preview_import(&bad_file, &book).is_err(),
        "wrong edition"
    );
    wrong["editionId"] = json!(id());
    wrong["schemaVersion"] = json!(99);
    fs::write(&bad_file, bytes(&wrong)).unwrap();
    assert!(
        importer.preview_import(&bad_file, &book).is_err(),
        "future schema"
    );
    fs::write(&bad_file, vec![b' '; MAXIMUM_BYTES + 1]).unwrap();
    assert!(
        importer.preview_import(&bad_file, &book).is_err(),
        "oversized import"
    );
    #[cfg(unix)]
    {
        let symbolic = dir.join("symbolic.json");
        std::os::unix::fs::symlink(&file, &symbolic).unwrap();
        assert!(
            importer.preview_import(&symbolic, &book).is_err(),
            "symlink input"
        );
    }
    assert_eq!(
        destination_store.load(&book).unwrap().unwrap(),
        before_invalid
    );

    cross_host_parity(dir, &file, &restored_prefs);
}

/// The desktop host's validator (`Reader/desktop/src/reader-state.cjs`) accepts the export, and its
/// output imports back with the same preferences. Skipped where Node.js is not installed.
fn cross_host_parity(dir: &Path, exported: &Path, preferences: &Value) {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("node is not installed; skipping the desktop validator check");
        return;
    }
    let validator =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Reader/desktop/src/reader-state.cjs");
    let output = dir.join("node-export.json");
    let script = "const fs=require('node:fs'); const {validateState}=require(process.argv[1]); const value=JSON.parse(fs.readFileSync(process.argv[2],'utf8')); const validated=validateState(value,value.editionId,{manifest:[{path:'chapter.xhtml'}]}); require('node:assert/strict').deepEqual(validated.preferences,value.preferences); fs.writeFileSync(process.argv[3],JSON.stringify(validated));";
    let status = Command::new("node")
        .args(["-e", script])
        .arg(&validator)
        .arg(exported)
        .arg(&output)
        .status()
        .unwrap();
    assert!(status.success(), "the desktop validator refused the export");
    let store = ReaderStateStore::new(dir.join("cross-host"));
    let transfer = ReaderStateTransfer::new(&store);
    let book = publication(&id(), &["chapter.xhtml"], &["chapter.xhtml"]);
    let preview = transfer.preview_import(&output, &book).unwrap();
    assert!(transfer.apply(&preview, false).unwrap());
    let saved = parse(&store.load(&book).unwrap().unwrap());
    assert_eq!(&saved["preferences"], preferences);
}
