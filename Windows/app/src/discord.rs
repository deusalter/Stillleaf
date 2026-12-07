//! Optional Discord Rich Presence: `AppModel`'s sharing settings and `publishPresence` for Windows.
//!
//! Off by default. The settings live in `discord.json` in the data folder. While sharing is on, a
//! background thread looks at the tracker once a second (every five seconds with no reader open) and
//! hands the card, or its absence, to `stillleaf_discord::DiscordPresence`, which talks to the Discord
//! app over its local pipe. While sharing is off the thread sleeps until the setting changes, and no
//! connection is opened. Quitting clears the card.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use stillleaf_core::BookRecord;
use stillleaf_discord::payload::uploaded_asset_key;
use stillleaf_discord::{
    Connector, DiscordPresence, PipeConnector, ReadingSample, SharingConfig, SharingGlue,
};
use stillleaf_rules::pages::{PageFilter, PageStatistics};
use stillleaf_rules::tracking::TrackerSnapshot;

use crate::library::Library;
use crate::tracker::Tracker;

const READING_CADENCE: Duration = Duration::from_secs(1);
const WAITING_CADENCE: Duration = Duration::from_secs(5);
/// How long the book record and the session's pages are reused before the journal is read again.
/// Activity updates are spaced 15 seconds apart anyway.
const JOURNAL_REFRESH: Duration = Duration::from_secs(15);

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Stored {
    enabled: bool,
    application_id: String,
    asset_key: String,
}

impl From<&Stored> for SharingConfig {
    fn from(stored: &Stored) -> Self {
        SharingConfig {
            enabled: stored.enabled,
            application_id: stored.application_id.clone(),
            asset_key: stored.asset_key.clone(),
        }
    }
}

/// The journal's view of the current session, read at most every `JOURNAL_REFRESH`.
#[derive(Default)]
struct Journal {
    key: Option<(String, Option<String>)>,
    read_at: Option<Instant>,
    book: Option<BookRecord>,
    session_pages: i64,
}

#[derive(Default)]
struct Model {
    glue: SharingGlue,
    journal: Journal,
    /// The book the last look was about, for "excluded from sharing".
    book: Option<BookRecord>,
}

pub struct Sharing {
    path: PathBuf,
    stored: Mutex<Stored>,
    presence: DiscordPresence,
    model: Mutex<Model>,
    library: Arc<Library>,
    tracker: Arc<Tracker>,
    wake: Mutex<Option<Sender<()>>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordSnapshot {
    enabled: bool,
    application_id: String,
    asset_key: String,
    needs_setup: bool,
    status: String,
    last_result: Option<String>,
}

impl Sharing {
    pub fn start(
        root: &Path,
        library: Arc<Library>,
        tracker: Arc<Tracker>,
    ) -> Result<Arc<Sharing>, String> {
        let path = root.join("discord.json");
        let stored: Stored = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let connector: Box<dyn Connector> = Box::new(PipeConnector);
        // Development: behave as if Discord were not running, on a PC where it is.
        #[cfg(debug_assertions)]
        let connector: Box<dyn Connector> =
            if std::env::var_os("STILLLEAF_SMOKE_NO_DISCORD").is_some() {
                Box::new(|| -> Option<Box<dyn stillleaf_discord::Stream>> { None })
            } else {
                connector
            };
        let presence = DiscordPresence::start(connector)
            .map_err(|e| format!("Discord sharing could not start: {e}"))?;
        let (wake, wakes) = channel::<()>();
        let sharing = Arc::new(Sharing {
            path,
            stored: Mutex::new(stored),
            presence,
            model: Mutex::default(),
            library,
            tracker,
            wake: Mutex::new(Some(wake)),
        });
        let worker = Arc::clone(&sharing);
        std::thread::Builder::new()
            .name("stillleaf-sharing".into())
            .spawn(move || loop {
                let outcome = if worker.config().enabled {
                    let cadence = if worker.publish() {
                        READING_CADENCE
                    } else {
                        WAITING_CADENCE
                    };
                    wakes
                        .recv_timeout(cadence)
                        .map_err(|e| e == RecvTimeoutError::Disconnected)
                } else {
                    // Nothing at all happens while sharing is off.
                    wakes.recv().map_err(|_| true)
                };
                if outcome == Err(true) {
                    break;
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(sharing)
    }

    fn config(&self) -> SharingConfig {
        SharingConfig::from(&*self.stored.lock().unwrap())
    }

    fn wake(&self) {
        if let Some(wake) = self.wake.lock().unwrap().as_ref() {
            let _ = wake.send(());
        }
    }

    /// One look at the reader: shows, updates or clears the card. Returns whether a reader is open.
    fn publish(&self) -> bool {
        let config = self.config();
        let view = self.tracker.presence();
        let uptime = stillleaf_platform::uptime();
        let latest_input = uptime - stillleaf_platform::idle_seconds();
        let mut model = self.model.lock().unwrap();
        let (book, session_pages) = if config.enabled && view.front_book.is_some() {
            self.read_journal(&mut model.journal, &view.snapshot)
        } else {
            (None, 0)
        };
        let sample = ReadingSample {
            snapshot: &view.snapshot,
            book: book.as_ref(),
            front_book: view.front_book.as_ref(),
            tracking_enabled: view.tracking_enabled,
            uptime,
            latest_input,
            session_pages,
        };
        let card = model.glue.sample(&sample, &config);
        self.presence.update(card, &config);
        let status = self.presence.status();
        model.glue.remember(&status);
        model.book = book.or(view.snapshot.book);
        view.readers_open
    }

    /// The journal's current record of the session's book and its qualified pages (the Mac's
    /// `pages(forSessionID:)`).
    fn read_journal(
        &self,
        journal: &mut Journal,
        snapshot: &TrackerSnapshot,
    ) -> (Option<BookRecord>, i64) {
        let Some(book_id) = snapshot.book.as_ref().map(|b| b.id.clone()) else {
            return (None, 0);
        };
        let key = Some((book_id.clone(), snapshot.session_id.clone()));
        let fresh = journal.key == key
            && journal
                .read_at
                .is_some_and(|at| at.elapsed() < JOURNAL_REFRESH);
        if !fresh {
            let read = self.library.with_store(|store| {
                let archive = store.archive()?;
                let book = archive.books.iter().find(|b| b.id == book_id).cloned();
                let pages = match snapshot.session_id.as_deref() {
                    Some(session) => {
                        let intervals = store.effective_intervals()?;
                        PageStatistics::snapshot(&archive.events, &intervals, &archive.merges)
                            .pages(PageFilter::session(session), false)
                    }
                    None => 0,
                };
                Ok::<_, stillleaf_core::ReadingStoreError>((book, pages))
            });
            // A failed read keeps the last good one; the tracker reports storage problems itself.
            if let Ok((book, pages)) = read {
                journal.book = book;
                journal.session_pages = pages;
            } else if journal.key != key {
                journal.book = None;
                journal.session_pages = 0;
            }
            journal.key = key;
            journal.read_at = Some(Instant::now());
        }
        (journal.book.clone(), journal.session_pages)
    }

    pub fn snapshot(&self) -> DiscordSnapshot {
        let stored = self.stored.lock().unwrap().clone();
        let config = SharingConfig::from(&stored);
        let presence_status = self.presence.status();
        let mut model = self.model.lock().unwrap();
        model.glue.remember(&presence_status);
        let status = model
            .glue
            .status(&config, model.book.as_ref(), &presence_status);
        DiscordSnapshot {
            enabled: stored.enabled,
            needs_setup: config.needs_application_id(),
            application_id: stored.application_id,
            asset_key: stored.asset_key,
            status,
            last_result: model.glue.last_result().map(str::to_owned),
        }
    }

    fn save(&self, change: impl FnOnce(&mut Stored)) -> Result<(), String> {
        let mut stored = self.stored.lock().unwrap();
        let mut changed = stored.clone();
        change(&mut changed);
        let data = serde_json::to_vec_pretty(&changed).map_err(|e| e.to_string())?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, data)
            .and_then(|()| std::fs::rename(&temporary, &self.path))
            .map_err(|e| format!("Discord settings could not be saved: {e}"))?;
        *stored = changed;
        Ok(())
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.save(|stored| stored.enabled = enabled)?;
        // Turning sharing off clears the card now, not on the next look.
        self.publish();
        self.wake();
        Ok(())
    }

    pub fn set_details(&self, application_id: &str, asset_key: &str) -> Result<(), String> {
        let application_id = application_id.trim();
        if !application_id.is_empty()
            && !(application_id.len() <= 32 && application_id.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("An Application ID is the number shown in the Discord Developer Portal, not a token or a name.".into());
        }
        let asset_key = asset_key.trim();
        if !asset_key.is_empty() && uploaded_asset_key(asset_key).is_none() {
            return Err("An asset key is the name of an image uploaded to that Discord application: letters, numbers, - and _ only.".into());
        }
        self.save(|stored| {
            stored.application_id = application_id.to_owned();
            stored.asset_key = asset_key.to_owned();
        })?;
        if self.config().enabled {
            self.publish();
        }
        self.wake();
        Ok(())
    }

    /// Clears the card and closes the connection, as the app quits.
    pub fn shutdown(&self) {
        self.wake.lock().unwrap().take();
        self.presence.shutdown();
    }
}

pub mod commands {
    use std::sync::Arc;

    use tauri::State;

    use super::{DiscordSnapshot, Sharing};

    #[tauri::command]
    pub fn discord_settings(sharing: State<'_, Arc<Sharing>>) -> DiscordSnapshot {
        sharing.snapshot()
    }

    #[tauri::command]
    pub fn set_discord_sharing(
        sharing: State<'_, Arc<Sharing>>,
        enabled: bool,
    ) -> Result<DiscordSnapshot, String> {
        sharing.set_enabled(enabled)?;
        Ok(sharing.snapshot())
    }

    #[tauri::command]
    pub fn save_discord_details(
        sharing: State<'_, Arc<Sharing>>,
        application_id: String,
        asset_key: String,
    ) -> Result<DiscordSnapshot, String> {
        sharing.set_details(&application_id, &asset_key)?;
        Ok(sharing.snapshot())
    }
}
