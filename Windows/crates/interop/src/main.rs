//! `stillleaf-interop`: one Stillleaf device on the command line, built from the Windows app's own
//! crates (journal, EPUB import, folder sync), so a script can drive it next to another device.
//!
//! macOS CI runs `scripts/interop-sync.swift`, which plays a Mac with the Mac's real `FolderSync`
//! and drives this binary as the Windows device, both syncing through one folder.
//! `Windows/scripts/interop-rehearsal.mjs` runs the same story with two of these devices.
//!
//! A device keeps everything under one data folder, as the app does under `%APPDATA%`:
//!
//! ```text
//! <data>/history.sqlite   the journal
//! <data>/Publications     imported EPUBs, one folder per edition
//! <data>/ReaderState      place, bookmarks and highlights per edition
//! <data>/sync.json        the device's sync memory (its id, tombstones, what it last merged)
//! ```
//!
//! Every command prints one JSON object on stdout; errors go to stderr with exit status 1, and a
//! usage error exits with 2. Dates are epoch milliseconds, as in the journal's JSON.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Value};
use stillleaf_core::{
    new_id, IntervalDisposition, ReadingInterval, ReadingMode, ReadingStore, SwiftDate,
};
use stillleaf_epub::{is_edition_id, EpubPublication};
use stillleaf_sync::{
    Edition, FolderSync, LibraryHooks, PassOptions, ReaderStateStore, Summary, SyncHost,
    PLATFORM_WINDOWS,
};

type Error = Box<dyn std::error::Error + Send + Sync>;

const USAGE: &str = "\
usage: stillleaf-interop <command> [--option value ...]

  init           --data <dir>
  import-epub    --data <dir> --file <epub>
  add-reading    --data <dir> (--title <title> | --book <book id>) --start-ms <ms> --minutes <m>
                 [--session <id>] [--timezone <IANA name, default UTC>]
  save-state     --data <dir> --edition <edition id> --file <state.json> [--saved-at-ms <ms>]
  delete-session --data <dir> --session <id> [--at-ms <ms>]
  sync           --data <dir> --folder <dir> --name <device name> [--now-ms <ms>]
  dump           --data <dir> [--archive-out <file>]
";

/// A usage mistake, reported with the usage text and exit status 2.
#[derive(Debug)]
struct Usage(String);

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Usage {}

fn usage(message: impl Into<String>) -> Error {
    Box::new(Usage(message.into()))
}

/// `--name value` pairs after the command.
struct Options {
    values: BTreeMap<String, String>,
}

impl Options {
    fn parse(args: &[String], allowed: &[&str]) -> Result<Options, Error> {
        let mut values = BTreeMap::new();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let Some(name) = arg.strip_prefix("--") else {
                return Err(usage(format!("unexpected argument {arg:?}")));
            };
            if !allowed.contains(&name) {
                return Err(usage(format!("unknown option --{name}")));
            }
            let Some(value) = iter.next() else {
                return Err(usage(format!("--{name} needs a value")));
            };
            if values.insert(name.to_owned(), value.clone()).is_some() {
                return Err(usage(format!("--{name} given twice")));
            }
        }
        Ok(Options { values })
    }

    fn optional(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    fn required(&self, name: &str) -> Result<&str, Error> {
        self.optional(name)
            .ok_or_else(|| usage(format!("--{name} is required")))
    }

    fn number(&self, name: &str) -> Result<Option<f64>, Error> {
        self.optional(name)
            .map(|text| {
                text.parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| usage(format!("--{name} must be a number, not {text:?}")))
            })
            .transpose()
    }

    /// A date given in epoch milliseconds, read as the journal's JSON decoder reads one.
    fn date(&self, name: &str) -> Result<Option<SwiftDate>, Error> {
        Ok(self.number(name)?.map(SwiftDate::from_json_millis))
    }
}

/// A device's data folder.
struct DataDir {
    root: PathBuf,
}

impl DataDir {
    fn new(options: &Options) -> Result<DataDir, Error> {
        let root = PathBuf::from(options.required("data")?);
        fs::create_dir_all(&root)?;
        Ok(DataDir { root })
    }

    fn journal(&self) -> Result<ReadingStore, Error> {
        Ok(ReadingStore::open(self.root.join("history.sqlite"))?)
    }

    fn publications(&self) -> PathBuf {
        self.root.join("Publications")
    }

    fn reader_states(&self) -> ReaderStateStore {
        ReaderStateStore::new(self.root.join("ReaderState"))
    }

    fn memory(&self) -> PathBuf {
        self.root.join("sync.json")
    }

    /// The device's sync memory with no folder: enough to note a deletion as it happens, which the
    /// apps do whether or not the folder can be reached.
    fn offline_sync(&self) -> FolderSync {
        FolderSync::new(
            self.root.join("SyncFolderUnavailable"),
            self.memory(),
            "",
            PLATFORM_WINDOWS,
        )
    }

    fn edition(&self, id: &str) -> Result<EpubPublication, Error> {
        if !is_edition_id(id) {
            return Err(usage(format!("{id:?} is not an edition id")));
        }
        let receipt = fs::read(self.publications().join(id).join("publication.json"))
            .map_err(|e| format!("edition {id} is not on this device: {e}"))?;
        Ok(EpubPublication::from_json(&receipt)?)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(command, rest) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) if error.is::<Usage>() => {
            eprintln!("stillleaf-interop {command}: {error}");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("stillleaf-interop {command}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &str, args: &[String]) -> Result<Value, Error> {
    match command {
        "init" => init(&Options::parse(args, &["data"])?),
        "import-epub" => import_epub(&Options::parse(args, &["data", "file"])?),
        "add-reading" => add_reading(&Options::parse(
            args,
            &[
                "data", "title", "book", "start-ms", "minutes", "session", "timezone",
            ],
        )?),
        "save-state" => save_state(&Options::parse(
            args,
            &["data", "edition", "file", "saved-at-ms"],
        )?),
        "delete-session" => delete_session(&Options::parse(args, &["data", "session", "at-ms"])?),
        "sync" => sync(&Options::parse(
            args,
            &["data", "folder", "name", "now-ms"],
        )?),
        "dump" => dump(&Options::parse(args, &["data", "archive-out"])?),
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            std::process::exit(0)
        }
        other => Err(usage(format!("unknown command {other:?}"))),
    }
}

fn init(options: &Options) -> Result<Value, Error> {
    let data = DataDir::new(options)?;
    data.journal()?;
    fs::create_dir_all(data.publications())?;
    fs::create_dir_all(data.root.join("ReaderState"))?;
    Ok(json!({ "data": data.root }))
}

fn import_epub(options: &Options) -> Result<Value, Error> {
    let data = DataDir::new(options)?;
    let file = PathBuf::from(options.required("file")?);
    let mut journal = data.journal()?;
    let publications = data.publications();
    let states = data.reader_states();
    let mut host = SyncHost {
        journal: &mut journal,
        publications: &publications,
        reader_states: &states,
    };
    let publication = host.import_book(&file)?;
    Ok(json!({
        "editionID": publication.id,
        "bookID": format!("epub:{}", publication.id),
        "title": publication.title,
        "spine": publication.spine,
    }))
}

fn add_reading(options: &Options) -> Result<Value, Error> {
    let data = DataDir::new(options)?;
    let mut journal = data.journal()?;
    let book_id = match (options.optional("book"), options.optional("title")) {
        (Some(id), None) => id.to_owned(),
        (None, Some(title)) => journal
            .archive()?
            .books
            .into_iter()
            .find(|b| b.title == title)
            .map(|b| b.id)
            .ok_or_else(|| format!("no book titled {title:?} in this journal"))?,
        _ => return Err(usage("give exactly one of --title and --book")),
    };
    let start = options
        .date("start-ms")?
        .ok_or_else(|| usage("--start-ms is required"))?;
    let minutes = options
        .number("minutes")?
        .ok_or_else(|| usage("--minutes is required"))?;
    let interval = ReadingInterval {
        id: new_id(),
        session_id: options
            .optional("session")
            .map(str::to_owned)
            .unwrap_or_else(new_id),
        book_id,
        start,
        end: start.adding(minutes * 60.0),
        duration: minutes * 60.0,
        timezone_id: options.optional("timezone").unwrap_or("UTC").to_owned(),
        mode: ReadingMode::Automatic,
        disposition: IntervalDisposition::Credited,
        audio_session_id: None,
    };
    journal.append_interval(&interval)?;
    Ok(json!({
        "intervalID": interval.id,
        "sessionID": interval.session_id,
        "bookID": interval.book_id,
        "startMs": interval.start.json_millis(),
        "endMs": interval.end.json_millis(),
        "duration": interval.duration,
    }))
}

/// Saves a reader state as the reader would, and dates the file as when the reader saved it: a
/// device dates its place by that file time.
fn save_state(options: &Options) -> Result<Value, Error> {
    let data = DataDir::new(options)?;
    let publication = data.edition(options.required("edition")?)?;
    let state = fs::read(options.required("file")?)?;
    let states = data.reader_states();
    states.save(&state, &publication)?;
    if let Some(saved_at) = options.date("saved-at-ms")? {
        let time = UNIX_EPOCH + Duration::from_secs_f64(saved_at.unix().max(0.0));
        fs::OpenOptions::new()
            .write(true)
            .open(states.state_path(&publication)?)?
            .set_modified(time)?;
    }
    Ok(json!({ "editionID": publication.id }))
}

/// Deletes a session and notes the deletion in the device's sync memory, as the app does.
fn delete_session(options: &Options) -> Result<Value, Error> {
    let data = DataDir::new(options)?;
    let session = options.required("session")?;
    let mut journal = data.journal()?;
    let held = journal
        .archive()?
        .intervals
        .iter()
        .any(|i| i.session_id == session);
    if !held {
        return Err(format!("no session {session:?} in this journal").into());
    }
    journal.delete_session(session)?;
    let at = options.date("at-ms")?.unwrap_or_else(SwiftDate::now);
    data.offline_sync().record_deleted_session(session, at)?;
    Ok(json!({ "deletedSession": session }))
}

fn sync(options: &Options) -> Result<Value, Error> {
    let data = DataDir::new(options)?;
    let folder = PathBuf::from(options.required("folder")?);
    let name = options.required("name")?;
    let mut pass = PassOptions::at(options.date("now-ms")?.unwrap_or_else(SwiftDate::now));
    pass.offers_books = true;
    let mut journal = data.journal()?;
    let publications = data.publications();
    let states = data.reader_states();
    let mut folder_sync = FolderSync::new(&folder, data.memory(), name, PLATFORM_WINDOWS);
    let mut host = SyncHost {
        journal: &mut journal,
        publications: &publications,
        reader_states: &states,
    };
    let summary = folder_sync.sync(&mut host, &mut LibraryHooks, &pass)?;
    Ok(summary_json(&summary, folder_sync.device_id()))
}

fn summary_json(summary: &Summary, device_id: &str) -> Value {
    json!({
        "deviceID": device_id,
        "devices": summary.devices.iter().map(|d| json!({
            "id": d.id, "name": d.name, "platform": d.platform,
        })).collect::<Vec<_>>(),
        "journal": {
            "addedIntervals": summary.journal.added_intervals,
            "addedBooks": summary.journal.added_books,
            "addedEvents": summary.journal.added_events,
            "skippedSessions": summary.journal.skipped_sessions,
            "skippedCorrections": summary.journal.skipped_corrections,
        },
        "deletedSessions": summary.deleted_sessions,
        "deletedBooks": summary.deleted_books,
        "importedBooks": summary.imported_books,
        "offeredBooks": summary.offered_books,
        "readerUpdates": summary.reader_updates,
        "waitingForDownload": summary.waiting_for_download,
        "warnings": summary.warnings,
        "changedLocalData": summary.changed_local_data(),
    })
}

/// What the device holds: its journal (as the JSON export), its books and its reader state.
fn dump(options: &Options) -> Result<Value, Error> {
    let data = DataDir::new(options)?;
    let mut journal = data.journal()?;
    let encoded = journal
        .encoded_archive(None)?
        .ok_or("the journal could not be encoded")?;
    if let Some(out) = options.optional("archive-out") {
        // The exact bytes, for a reader that compares dates bit for bit.
        fs::write(out, &encoded)?;
    }
    let archive: Value = serde_json::from_slice(&encoded)?;
    let publications = data.publications();
    let states = data.reader_states();
    let host = SyncHost {
        journal: &mut journal,
        publications: &publications,
        reader_states: &states,
    };
    let editions: Vec<Edition> = host.editions();
    let mut reader_states = serde_json::Map::new();
    for edition in &editions {
        if let Some(state) = states.load(&edition.publication)? {
            reader_states.insert(
                edition.publication.id.clone(),
                serde_json::from_slice(&state)?,
            );
        }
    }
    let device_id = fs::read(data.memory())
        .ok()
        .and_then(|m| serde_json::from_slice::<Value>(&m).ok())
        .and_then(|m| m.get("deviceID").cloned())
        .unwrap_or(Value::Null);
    Ok(json!({
        "deviceID": device_id,
        "editions": editions.iter().map(|e| json!({
            "id": e.publication.id,
            "title": e.publication.title,
            "spine": e.publication.spine,
        })).collect::<Vec<_>>(),
        "readerStates": reader_states,
        "readerStateFiles": state_files(states.directory()),
        "archive": archive,
    }))
}

fn state_files(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}
