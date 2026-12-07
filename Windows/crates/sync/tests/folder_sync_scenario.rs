//! Port of `Tests/BooksPlatformTests/FolderSyncScenario.swift` and `FolderSyncTests.swift`.
//!
//! Devices, each with its own journal, books and reader state, syncing through one folder. This is
//! the whole of sync except the apps' own screens: what crosses, what is left out, and what
//! deletions do.

mod common;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Value};
use stillleaf_core::{
    new_id, IntervalDisposition, ProgressObservation, ReadingInterval, ReadingMode, ReadingStore,
    SwiftDate,
};
use stillleaf_epub::{import_epub, EpubPublication};
use stillleaf_sync::{
    iso8601, Edition, FolderSync, FolderSyncError, LibraryHooks, PassOptions, ReaderStateStore,
    Summary, SyncHost,
};

/// One device: what an app holds, and the pass an app runs.
struct Device {
    store: ReadingStore,
    publications: PathBuf,
    states: ReaderStateStore,
    sync: FolderSync,
}

impl Device {
    fn new(name: &str, root: &Path, folder: &Path) -> Device {
        let home = root.join(name);
        fs::create_dir_all(&home).unwrap();
        Device {
            store: ReadingStore::open(home.join("history.sqlite")).unwrap(),
            publications: home.join("Publications"),
            states: ReaderStateStore::new(home.join("ReaderState")),
            sync: FolderSync::new(folder, home.join("sync.json"), name, "test"),
        }
    }

    fn host(&mut self) -> (SyncHost<'_>, &mut FolderSync) {
        (
            SyncHost {
                journal: &mut self.store,
                publications: &self.publications,
                reader_states: &self.states,
            },
            &mut self.sync,
        )
    }

    fn add(&mut self, epub: &Path) -> EpubPublication {
        self.host().0.import_book(epub).unwrap()
    }

    fn delete_book(&mut self, id: &str) {
        self.host().0.delete_book(id).unwrap();
    }

    fn editions(&mut self) -> Vec<Edition> {
        self.host().0.editions()
    }

    fn pass(&mut self, now: SwiftDate) -> Result<Summary, FolderSyncError> {
        self.pass_busy(now, &[])
    }

    fn pass_busy(&mut self, now: SwiftDate, busy: &[&str]) -> Result<Summary, FolderSyncError> {
        let mut options = PassOptions::at(now);
        options.busy = busy.iter().map(|s| s.to_string()).collect();
        let (mut host, sync) = self.host();
        sync.sync(&mut host, &mut LibraryHooks, &options)
    }

    fn state(&self, book: &EpubPublication) -> Option<Value> {
        self.states
            .load(book)
            .unwrap()
            .map(|data| serde_json::from_slice(&data).unwrap())
    }

    fn session_ids(&mut self) -> HashSet<String> {
        self.store
            .archive()
            .unwrap()
            .intervals
            .into_iter()
            .map(|i| i.session_id)
            .collect()
    }
}

fn now() -> SwiftDate {
    SwiftDate::now()
}

fn at(minutes: f64) -> SwiftDate {
    SwiftDate::from_unix(1_790_000_000.0 + minutes * 60.0)
}

/// `ISO8601DateFormatter().string(from:)`, without fractions.
fn stamp(date: SwiftDate) -> String {
    let text = iso8601::format(date);
    format!("{}Z", &text[..19])
}

fn interval(book: &str, session: &str, from: f64, to: f64) -> ReadingInterval {
    ReadingInterval {
        id: new_id(),
        session_id: session.into(),
        book_id: book.into(),
        start: at(from),
        end: at(to),
        duration: (to - from) * 60.0,
        timezone_id: "UTC".into(),
        mode: ReadingMode::Automatic,
        disposition: IntervalDisposition::Credited,
        audio_session_id: None,
    }
}

struct Story {
    chapter: String,
    failures: Vec<String>,
}

impl Story {
    fn expect(&mut self, condition: bool, name: impl Into<String>) {
        if !condition {
            self.failures.push(name.into());
        }
    }

    fn locator(&self, progression: f64) -> Value {
        json!({"href": self.chapter, "type": "application/xhtml+xml", "locations": {"progression": progression, "totalProgression": progression}})
    }

    fn bookmark(&self, id: &str, created: SwiftDate) -> Value {
        json!({"id": id, "locator": self.locator(0.1), "createdAt": stamp(created)})
    }

    fn note(&self, id: &str, text: &str, created: SwiftDate, updated: SwiftDate) -> Value {
        json!({"id": id, "locator": self.locator(0.2), "quote": "a shared book", "note": text, "color": "gold",
               "createdAt": stamp(created), "updatedAt": stamp(updated)})
    }

    /// Saves a state as the reader would, and dates the file as when the reader saved it.
    #[allow(clippy::too_many_arguments)]
    fn save(
        &self,
        device: &Device,
        book: &EpubPublication,
        revision: i64,
        position: f64,
        bookmarks: Value,
        annotations: Value,
        preferences: Option<Value>,
        saved_at: SwiftDate,
    ) {
        let preferences = preferences.unwrap_or_else(default_preferences);
        let state = json!({"schemaVersion": 1, "editionId": book.id, "revision": revision, "position": self.locator(position),
                           "preferences": preferences, "bookmarks": bookmarks, "annotations": annotations});
        device
            .states
            .save(&serde_json::to_vec(&state).unwrap(), book)
            .unwrap();
        let file = device.states.directory().join(format!("{}.json", book.id));
        let time = UNIX_EPOCH + Duration::from_secs_f64(saved_at.unix());
        fs::OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }
}

fn default_preferences() -> Value {
    json!({"theme": "paper", "fontFamily": "serif", "fontSize": 1.2, "lineHeight": 1.6, "measure": 68})
}

fn ids(state: &Option<Value>, key: &str) -> BTreeSet<String> {
    state
        .as_ref()
        .and_then(|s| s[key].as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn set(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|s| s.to_string()).collect()
}

fn progression(state: &Option<Value>) -> Option<f64> {
    state.as_ref()?["position"]["locations"]["progression"].as_f64()
}

fn revision(state: &Option<Value>) -> i64 {
    state
        .as_ref()
        .and_then(|s| s["revision"].as_i64())
        .unwrap_or(0)
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[test]
fn two_devices_stay_in_step_through_a_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let epub = root.join("shared.epub");
    common::write_shared_epub(&epub);
    let folder = root.join("Sync Folder");
    fs::create_dir_all(&folder).unwrap();
    let books = folder.join("books");
    let mut mac = Device::new("Mac", root, &folder);
    let mut phone = Device::new("iPhone", root, &folder);
    let mut story = Story {
        chapter: String::new(),
        failures: Vec::new(),
    };

    // 1. The Mac has a book, some reading, a place, a bookmark and a highlight. The phone has nothing.
    let book = mac.add(&epub);
    let book_id = format!("epub:{}", book.id);
    let book_file = books.join(format!("{}.epub", book.id));
    story.chapter = book.spine.first().cloned().unwrap_or_default();
    mac.store
        .append_interval(&interval(&book_id, "mac-1", 0.0, 20.0))
        .unwrap();
    mac.store
        .append_progress(&ProgressObservation {
            id: new_id(),
            book_id: book_id.clone(),
            observed_at: at(20.0),
            page: None,
            total_pages: None,
            fraction: Some(0.25),
            location: None,
            source: "stillleaf-epub-location".into(),
            reliable: true,
            audio: None,
            session_id: None,
        })
        .unwrap();
    story.save(
        &mac,
        &book,
        3,
        0.25,
        json!([story.bookmark("b1", at(5.0))]),
        json!([story.note("n1", "first thought", at(6.0), at(6.0))]),
        None,
        at(20.0),
    );
    let first = mac.pass(at(21.0)).unwrap();
    story.expect(
        first.offered_books == 1 && first.devices.is_empty(),
        "the first device publishes its book and sees no others",
    );
    story.expect(
        book_file.exists(),
        "the book file is in the folder under its edition id",
    );

    let arrival = phone.pass(at(22.0)).unwrap();
    story.expect(
        arrival.imported_books == 1
            && arrival.journal.added_intervals == 1
            && arrival.journal.added_books == 1,
        format!("the phone receives the book and its history: {arrival:?}"),
    );
    story.expect(
        arrival
            .devices
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>()
            == ["Mac"],
        "the phone sees the Mac by name",
    );
    story.expect(
        phone.store.archive().unwrap().progress.len() == 1,
        "progress observations cross, so the library shows the same place",
    );
    let phone_book = import_epub(&epub, &phone.publications).unwrap().publication;
    story.expect(
        phone_book.id == book.id,
        "the same file is the same edition on both devices",
    );
    let phone_state = phone.state(&book);
    story.expect(
        progression(&phone_state) == Some(0.25)
            && ids(&phone_state, "bookmarks") == set(&["b1"])
            && ids(&phone_state, "annotations") == set(&["n1"]),
        "the phone opens at the Mac's place with its bookmark and highlight",
    );

    // 2. The phone reads on, removes the bookmark, adds one, and rewrites the note. Appearance stays its own.
    phone
        .store
        .append_interval(&interval(&book_id, "phone-1", 30.0, 50.0))
        .unwrap();
    let mut phone_look = default_preferences();
    phone_look["fontSize"] = json!(1.0);
    phone_look["theme"] = json!("night");
    story.save(
        &phone,
        &book,
        revision(&phone_state) + 4,
        0.6,
        json!([story.bookmark("b2", at(40.0))]),
        json!([story.note("n1", "second thought", at(6.0), at(45.0))]),
        Some(phone_look),
        at(50.0),
    );
    phone.pass(at(51.0)).unwrap();
    let back = mac.pass(at(52.0)).unwrap();
    let mac_state = mac.state(&book);
    story.expect(
        back.journal.added_intervals == 1 && back.reader_updates == [book.id.clone()],
        format!("the Mac receives the phone's reading and state: {back:?}"),
    );
    story.expect(
        progression(&mac_state) == Some(0.6),
        "the place follows whichever device read last",
    );
    story.expect(
        ids(&mac_state, "bookmarks") == set(&["b2"]),
        "a bookmark removed on the phone is removed on the Mac, and the new one arrives",
    );
    story.expect(
        mac_state
            .as_ref()
            .map(|s| s["annotations"][0]["note"].clone())
            == Some(json!("second thought")),
        "the newer version of a highlight's note wins",
    );
    story.expect(
        mac_state
            .as_ref()
            .map(|s| s["preferences"]["theme"].clone())
            == Some(json!("paper")),
        "appearance is never taken from another device",
    );

    // 3. A device that syncs without having read must not hand an old place back as if it were new.
    let mac_state = mac.state(&book);
    story.save(
        &mac,
        &book,
        revision(&mac_state) + 1,
        0.8,
        mac_state.as_ref().unwrap()["bookmarks"].clone(),
        mac_state.as_ref().unwrap()["annotations"].clone(),
        None,
        at(60.0),
    );
    phone.pass(at(70.0)).unwrap(); // the phone has not seen 0.8 yet and rewrites nothing newer
    mac.pass(at(71.0)).unwrap();
    let mac_state = mac.state(&book);
    story.expect(
        progression(&mac_state) == Some(0.8),
        "a later sync by a device that did not read does not pull the place back",
    );
    phone.pass(at(72.0)).unwrap();
    let phone_state = phone.state(&book);
    story.expect(
        progression(&phone_state) == Some(0.8),
        "and the phone then moves up to the Mac's place",
    );
    story.expect(
        phone_state
            .as_ref()
            .map(|s| s["preferences"]["theme"].clone())
            == Some(json!("night")),
        "keeping its own appearance",
    );

    // 4. A book that is open in a reader is published but not written under the reader.
    story.save(
        &mac,
        &book,
        revision(&mac_state) + 1,
        0.9,
        mac_state.as_ref().unwrap()["bookmarks"].clone(),
        mac_state.as_ref().unwrap()["annotations"].clone(),
        None,
        at(80.0),
    );
    mac.pass(at(81.0)).unwrap();
    let while_open = phone.pass_busy(at(82.0), &[&book.id]).unwrap();
    story.expect(
        while_open.reader_updates.is_empty() && progression(&phone.state(&book)) == Some(0.8),
        "an open book's state is left alone",
    );
    phone.pass(at(83.0)).unwrap();
    story.expect(
        progression(&phone.state(&book)) == Some(0.9),
        "and catches up once the reader has closed",
    );

    // 5. Reading recorded on both devices for the same minutes: each keeps its own and leaves the other's out.
    mac.store
        .append_interval(&interval(&book_id, "mac-clash", 100.0, 120.0))
        .unwrap();
    phone
        .store
        .append_interval(&interval(&book_id, "phone-clash", 110.0, 130.0))
        .unwrap();
    mac.pass(at(131.0)).unwrap();
    let clash = phone.pass(at(132.0)).unwrap();
    story.expect(
        clash.journal.skipped_sessions == ["mac-clash"],
        "overlapping reading from the other device is left out, not merged into double time",
    );
    let mac_clash = mac.pass(at(133.0)).unwrap();
    story.expect(
        mac_clash.journal.skipped_sessions == ["phone-clash"],
        "on both devices",
    );
    story.expect(
        mac.store.effective_intervals().unwrap().len() == 3
            && phone.store.effective_intervals().unwrap().len() == 3,
        "everything else is on both",
    );

    // 6. A session deleted on the Mac is deleted on the phone and does not come back.
    mac.store.delete_session("mac-1").unwrap();
    mac.sync.record_deleted_session("mac-1", at(140.0)).unwrap();
    mac.pass(at(141.0)).unwrap();
    let deletion = phone.pass(at(142.0)).unwrap();
    story.expect(
        deletion.deleted_sessions == ["mac-1"],
        "the phone applies the Mac's deletion",
    );
    mac.pass(at(143.0)).unwrap();
    story.expect(
        !mac.session_ids().contains("mac-1"),
        "the deleted session is not brought back by the phone's journal",
    );
    story.expect(
        !phone.session_ids().contains("mac-1"),
        "and is gone from the phone",
    );

    // 7. With nothing new, a pass changes nothing and rewrites no journal file.
    let journal_file = folder
        .join("devices")
        .join(mac.sync.device_id())
        .join("journal.json");
    let before = modified(&journal_file);
    let idle = mac.pass(at(150.0)).unwrap();
    story.expect(
        !idle.changed_local_data() && idle.warnings.is_empty(),
        format!("an idle pass changes nothing: {idle:?}"),
    );
    story.expect(
        modified(&journal_file) == before,
        "an idle pass does not rewrite the journal file",
    );

    // 8. A book removed from one device with its history kept is not fetched again.
    fs::remove_dir_all(phone.publications.join(&book.id)).unwrap();
    phone.sync.decline_edition(&book.id).unwrap();
    let declined = phone.pass(at(160.0)).unwrap();
    story.expect(
        declined.imported_books == 0 && phone.editions().is_empty(),
        "a declined book stays off the device",
    );
    story.expect(
        phone
            .store
            .archive()
            .unwrap()
            .books
            .iter()
            .any(|b| b.id == book_id),
        "while its history stays",
    );

    // A third device joins and takes the book: unlike the phone, it has not declined it.
    let mut tablet = Device::new("iPad", root, &folder);
    let joined = tablet.pass(at(165.0)).unwrap();
    let names: BTreeSet<String> = joined.devices.iter().map(|d| d.name.clone()).collect();
    story.expect(
        joined.imported_books == 1 && names == set(&["Mac", "iPhone"]),
        "a third device joins and receives the book",
    );

    // 9. Deleting a book and its history on the Mac removes it everywhere, file included.
    // A book's record carries the real time it was first seen, so its deletion is dated by the real clock too.
    mac.delete_book(&book_id);
    mac.sync.record_deleted_book(&book_id, now()).unwrap();
    story.expect(
        !book_file.exists(),
        "the deleted book's file leaves the folder",
    );
    mac.pass(now()).unwrap();
    let gone = phone.pass(now()).unwrap();
    story.expect(
        gone.deleted_books == [book_id.clone()],
        "the phone deletes the book too",
    );
    mac.pass(now()).unwrap();
    story.expect(
        mac.store.archive().unwrap().books.is_empty()
            && phone.store.archive().unwrap().books.is_empty(),
        "and neither journal brings it back",
    );
    story.expect(
        mac.store.archive().unwrap().intervals.is_empty(),
        "with its reading",
    );
    let gone_too = tablet.pass(now()).unwrap();
    story.expect(
        gone_too.deleted_books == [book_id.clone()] && tablet.editions().is_empty(),
        "the third device deletes it as well",
    );

    // 10. Importing the same file again afterwards is a new start, not something the old deletion swallows.
    mac.add(&epub);
    mac.store
        .append_interval(&interval(&book_id, "mac-again", 300.0, 310.0))
        .unwrap();
    // The record is observed after the deletion; a real import stamps it with the current time.
    mac.pass(now()).unwrap();
    let again = phone.pass(now()).unwrap();
    story.expect(
        again.journal.added_books == 1 && again.journal.added_intervals == 1,
        format!("a book imported again after its deletion syncs as new: {again:?}"),
    );
    story.expect(
        book_file.exists(),
        "and its file is offered again, the old deletion notwithstanding",
    );
    let revived = tablet.pass(now()).unwrap();
    story.expect(
        revived.imported_books == 1
            && tablet
                .editions()
                .iter()
                .any(|e| e.publication.id == book.id),
        format!(
            "so a device that had deleted it gets the file back, not just its history: {revived:?}"
        ),
    );
    story.expect(
        again.imported_books == 0 && phone.editions().is_empty(),
        "while the phone, which chose to keep it off, still does",
    );

    // 11. Putting a device down with a book open publishes where it stopped, without merging anything in.
    mac.store
        .append_interval(&interval(&book_id, "mac-later", 320.0, 330.0))
        .unwrap();
    mac.pass(now()).unwrap();
    tablet
        .store
        .append_interval(&interval(&book_id, "tablet-open", 340.0, 350.0))
        .unwrap();
    let tablet_revision = revision(&tablet.state(&book));
    story.save(
        &tablet,
        &book,
        tablet_revision + 1,
        0.4,
        json!([story.bookmark("b9", at(345.0))]),
        json!([]),
        None,
        now(),
    );
    {
        let editions = tablet.editions();
        let (mut host, sync) = tablet.host();
        sync.publish(&mut host, &editions, now()).unwrap();
    }
    story.expect(
        !tablet.session_ids().contains("mac-later"),
        "publishing takes nothing into the journal under the open book",
    );
    let picked_up = mac.pass(now()).unwrap();
    story.expect(
        picked_up.journal.added_intervals == 1 && picked_up.reader_updates == [book.id.clone()],
        format!("the other device receives the reading and the place: {picked_up:?}"),
    );
    let mac_state = mac.state(&book);
    story.expect(
        progression(&mac_state) == Some(0.4) && ids(&mac_state, "bookmarks") == set(&["b9"]),
        "and opens where the book was left open",
    );
    tablet.pass(now()).unwrap();
    story.expect(
        tablet.session_ids().contains("mac-later"),
        "the full pass after the book closes takes in what waited",
    );

    // 12. A journal that was replaced (a restore) has the other devices' reading merged into it afresh.
    mac.pass(now()).unwrap();
    mac.store.delete_session("tablet-open").unwrap(); // as a restored, older journal would lack it
    let unaware = mac.pass(now()).unwrap();
    story.expect(
        unaware.journal.added_intervals == 0,
        "an unchanged journal from another device is not merged twice",
    );
    mac.sync.forget_merged_journals().unwrap();
    let afresh = mac.pass(now()).unwrap();
    story.expect(
        afresh.journal.added_intervals == 1,
        format!("after a restore the other devices' reading comes back: {afresh:?}"),
    );

    // 13. One book whose state cannot be saved does not stop the rest of the pass.
    story.save(
        &tablet,
        &book,
        revision(&tablet.state(&book)) + 1,
        0.7,
        json!([story.bookmark("b9", at(345.0))]),
        json!([]),
        None,
        now(),
    );
    tablet.pass(now()).unwrap();
    for name in [format!("{}.json", book.id), format!("{}.json.bak", book.id)] {
        fs::write(mac.states.directory().join(name), b"not a reader state").unwrap();
    }
    mac.store.delete_session("mac-later").unwrap();
    mac.sync.record_deleted_session("mac-later", now()).unwrap();
    let hobbled = mac.pass(now()).unwrap();
    story.expect(
        hobbled.warnings.len() == 1 && hobbled.reader_updates.is_empty(),
        format!(
            "the book that could not be updated is reported: {:?}",
            hobbled.warnings
        ),
    );
    let late_deletion = tablet.pass(now()).unwrap();
    story.expect(
        late_deletion.deleted_sessions == ["mac-later"],
        "and the pass still published the deletion made on that device",
    );

    // 14. A device that deletes all its data takes its copy of the journal out of the folder.
    let phone_folder = folder.join("devices").join(phone.sync.device_id());
    story.expect(
        phone_folder.join("journal.json").exists(),
        "a device's journal is in its own folder",
    );
    phone.sync.remove_own_data().unwrap();
    story.expect(!phone_folder.exists(), "and leaves with the device");
    let without = tablet.pass(now()).unwrap();
    story.expect(
        without
            .devices
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>()
            == ["Mac"],
        "the others no longer see it",
    );

    // 15. A folder written by a newer format is refused rather than damaged.
    let future = root.join("Future");
    fs::create_dir_all(&future).unwrap();
    fs::write(
        future.join("stillleaf-sync.json"),
        br#"{"format":"stillleaf-sync","version":99}"#,
    )
    .unwrap();
    let mut stranger = Device::new("Later", root, &future);
    match stranger.pass(at(0.0)) {
        Ok(_) => story.expect(false, "a newer folder format must be refused"),
        Err(error) => story.expect(
            matches!(error, FolderSyncError::NewerFormat),
            "a newer folder format is refused with its own message",
        ),
    }

    assert_eq!(story.failures, Vec::<String>::new());
}
