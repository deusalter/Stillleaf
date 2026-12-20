//! Settings: reading goals, the tracking switch, sync between devices through a chosen folder, and the
//! journal's exports, backups and restore. Goals are saved the way the Mac's `saveSettings` saves them,
//! so a synced journal carries the same goal history on every device.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use stillleaf_core::{
    AnnualGoalEvidence, AuditEvent, DailyGoalUnit, GoalChange, ReadingStore, SwiftDate,
};
use stillleaf_rules::{ReadingGoalLimits, ReadingGoals, ReadingStatistics};
use stillleaf_sync::{FolderSync, LibraryHooks, PassOptions, SyncHost, PLATFORM_WINDOWS};

use crate::library::Library;
use crate::tracker::Tracker;

/// Automatic passes (launch, returning to the app) run at most this often; Sync now always runs.
const AUTOMATIC_SYNC_SPACING: Duration = Duration::from_secs(60);

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Preferences {
    tracking_disabled: bool,
    sync_folder: Option<PathBuf>,
    /// The welcome was shown and closed (finished or skipped), as the Mac's `onboardingCompleted`.
    onboarding_completed: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    /// Milliseconds since 1970, for the UI.
    at: f64,
    message: String,
    failed: bool,
}

pub struct Settings {
    path: PathBuf,
    sync_memory: PathBuf,
    preferences: Mutex<Preferences>,
    last_sync: Mutex<Option<SyncStatus>>,
    last_automatic: Mutex<Option<Instant>>,
    /// One pass at a time.
    syncing: Mutex<()>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    unit: DailyGoalUnit,
    minutes: f64,
    pages: f64,
    annual_books: Option<i64>,
    tracking_enabled: bool,
    timezone: String,
    sync_folder: Option<String>,
    last_sync: Option<SyncStatus>,
    data_folder: String,
}

impl Settings {
    pub fn open(root: &Path) -> Self {
        let path = root.join("settings.json");
        let preferences = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Settings {
            path,
            sync_memory: root.join("sync.json"),
            preferences: Mutex::new(preferences),
            last_sync: Mutex::new(None),
            last_automatic: Mutex::new(None),
            syncing: Mutex::new(()),
        }
    }

    fn save(&self, preferences: &Preferences) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(preferences).map_err(|e| e.to_string())?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, data).map_err(|e| e.to_string())?;
        std::fs::rename(&temporary, &self.path).map_err(|e| e.to_string())
    }

    /// A first launch shows the welcome; a journal that already has books (an upgrade, a restore, a
    /// synced PC) skips it, as on the Mac.
    pub fn needs_onboarding(&self, library: &Library) -> bool {
        if self.preferences.lock().unwrap().onboarding_completed {
            return false;
        }
        library.with_store(|store| store.archive().map(|a| a.books.is_empty()).unwrap_or(false))
    }

    pub fn complete_onboarding(&self) -> Result<(), String> {
        let mut preferences = self.preferences.lock().unwrap();
        preferences.onboarding_completed = true;
        self.save(&preferences)
    }

    pub fn tracking_enabled(&self) -> bool {
        !self.preferences.lock().unwrap().tracking_disabled
    }

    pub fn set_tracking(&self, enabled: bool) -> Result<(), String> {
        let mut preferences = self.preferences.lock().unwrap();
        preferences.tracking_disabled = !enabled;
        self.save(&preferences)
    }

    pub fn sync_folder(&self) -> Option<PathBuf> {
        self.preferences.lock().unwrap().sync_folder.clone()
    }

    pub fn set_sync_folder(&self, folder: Option<PathBuf>) -> Result<(), String> {
        let mut preferences = self.preferences.lock().unwrap();
        preferences.sync_folder = folder;
        *self.last_sync.lock().unwrap() = None;
        self.save(&preferences)
    }

    pub fn snapshot(
        &self,
        library: &Library,
        tracker: &Tracker,
    ) -> Result<SettingsSnapshot, String> {
        let timezone = tracker.status().timezone_id;
        let (latest, annual) = library.with_store(|store| -> Result<_, String> {
            let archive = store.archive().map_err(|e| e.to_string())?;
            let today = ReadingStatistics::day_key(SwiftDate::now(), &timezone);
            let latest = archive
                .goals
                .iter()
                .enumerate()
                .filter(|(_, g)| g.effective_day <= today)
                .max_by(|a, b| {
                    a.1.effective_day
                        .cmp(&b.1.effective_day)
                        .then(a.0.cmp(&b.0))
                })
                .map(|(_, g)| g.clone());
            Ok((
                latest,
                ReadingGoals::annual_target(year_of(&today), &archive.events),
            ))
        })?;
        Ok(SettingsSnapshot {
            unit: latest
                .as_ref()
                .map_or(DailyGoalUnit::Pages, GoalChange::resolved_unit),
            minutes: latest.as_ref().map_or(20.0, |g| g.minutes),
            pages: latest.as_ref().and_then(|g| g.pages).unwrap_or(20.0),
            annual_books: annual,
            tracking_enabled: tracker.enabled(),
            timezone,
            sync_folder: self.sync_folder().map(|p| p.to_string_lossy().into_owned()),
            last_sync: self.last_sync.lock().unwrap().clone(),
            data_folder: library.paths.root.to_string_lossy().into_owned(),
        })
    }

    /// Notes a deleted book for sync, so other devices delete it too instead of bringing it back
    /// (the Mac's `rememberForSync { recordDeletedBook }`). Nothing to note while not syncing.
    pub fn remember_deleted_book(&self, book_id: &str) -> Result<(), String> {
        let Some(folder) = self.sync_folder() else {
            return Ok(());
        };
        let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into());
        FolderSync::new(&folder, &self.sync_memory, device, PLATFORM_WINDOWS)
            .record_deleted_book(book_id, SwiftDate::now())
            .map_err(|e| e.to_string())
    }

    /// The same for a deleted reading session (`recordDeletedSession`).
    pub fn remember_deleted_session(&self, session_id: &str) -> Result<(), String> {
        let Some(folder) = self.sync_folder() else {
            return Ok(());
        };
        let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into());
        FolderSync::new(&folder, &self.sync_memory, device, PLATFORM_WINDOWS)
            .record_deleted_session(session_id, SwiftDate::now())
            .map_err(|e| e.to_string())
    }

    /// Runs one sync pass on this thread. Skipped while reading is being recorded, as on the Mac.
    pub fn sync_now(&self, library: &Library, tracker: &Tracker, busy: Vec<String>) -> SyncStatus {
        let status = self.pass(library, tracker, busy);
        *self.last_sync.lock().unwrap() = Some(status.clone());
        status
    }

    /// A pass on launch or on returning to the app, at most once a minute, on its own thread.
    pub fn sync_automatically(
        self: &Arc<Self>,
        library: Arc<Library>,
        tracker: Arc<Tracker>,
        busy: Vec<String>,
    ) {
        if self.sync_folder().is_none() {
            return;
        }
        {
            let mut last = self.last_automatic.lock().unwrap();
            if last.is_some_and(|at| at.elapsed() < AUTOMATIC_SYNC_SPACING) {
                return;
            }
            *last = Some(Instant::now());
        }
        let settings = Arc::clone(self);
        std::thread::spawn(move || {
            settings.sync_now(&library, &tracker, busy);
        });
    }

    fn pass(&self, library: &Library, tracker: &Tracker, busy: Vec<String>) -> SyncStatus {
        let at = SwiftDate::now();
        let status = |message: String, failed: bool| SyncStatus {
            at: at.unix() * 1000.0,
            message,
            failed,
        };
        let Some(folder) = self.sync_folder() else {
            return status("Choose a folder to sync through.".into(), true);
        };
        let Ok(_one_pass) = self.syncing.try_lock() else {
            return status("A sync is already running.".into(), false);
        };
        if tracker.recording() {
            return status(
                "Waiting until you stop reading, so nothing is recorded twice.".into(),
                false,
            );
        }
        let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into());
        let mut sync = FolderSync::new(&folder, &self.sync_memory, device, PLATFORM_WINDOWS);
        let mut options = PassOptions::at(at);
        options.busy = busy.into_iter().collect();
        let result = library.with_store(|store: &mut ReadingStore| {
            let mut host = SyncHost {
                journal: store,
                publications: &library.paths.publications,
                reader_states: &library.reader_states,
            };
            sync.sync(&mut host, &mut LibraryHooks, &options)
        });
        match result {
            Ok(summary) => {
                let others = summary
                    .devices
                    .iter()
                    .filter(|d| d.id != sync.device_id())
                    .count();
                let mut parts = vec![match others {
                    0 => "No other devices in this folder yet.".to_owned(),
                    1 => "Synced with 1 other device.".to_owned(),
                    n => format!("Synced with {n} other devices."),
                }];
                if summary.imported_books > 0 {
                    parts.push(format!(
                        "{} new {}.",
                        summary.imported_books,
                        plural(summary.imported_books, "book")
                    ));
                }
                if summary.waiting_for_download > 0 {
                    parts.push(format!(
                        "{} {} still downloading.",
                        summary.waiting_for_download,
                        plural(summary.waiting_for_download, "file")
                    ));
                }
                parts.extend(summary.warnings.iter().cloned());
                status(parts.join(" "), false)
            }
            Err(error) => status(format!("Sync failed: {error}"), true),
        }
    }
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        word.to_owned()
    } else {
        format!("{word}s")
    }
}

fn year_of(day_key: &str) -> i64 {
    day_key
        .get(..4)
        .and_then(|y| y.parse().ok())
        .unwrap_or(1970)
}

/// `AppModel.saveSettings`: a new daily goal effective today when it changed (carrying both values and
/// the chosen unit), and the year's books goal when it changed. Both or neither are saved.
pub fn save_goals(
    store: &mut ReadingStore,
    timezone: &str,
    unit: DailyGoalUnit,
    minutes: f64,
    pages: f64,
    annual_books: Option<i64>,
) -> Result<(), String> {
    let pages_ok = pages.is_finite()
        && pages.fract() == 0.0
        && ReadingGoalLimits::DAILY_PAGES.contains(&(pages as i64));
    let minutes_ok = minutes.is_finite()
        && (*ReadingGoalLimits::DAILY_MINUTES.start() as f64
            ..=*ReadingGoalLimits::DAILY_MINUTES.end() as f64)
            .contains(&minutes);
    let annual_ok = annual_books.is_none_or(|b| ReadingGoalLimits::ANNUAL_BOOKS.contains(&b));
    if !(pages_ok && minutes_ok && annual_ok) {
        return Err("Choose a whole-page goal from 1–10,000, a time goal from 1–1440 minutes, and a yearly goal from 1–10,000 books.".into());
    }
    let now = SwiftDate::now();
    let today = ReadingStatistics::day_key(now, timezone);
    let archive = store.archive().map_err(|e| e.to_string())?;
    let current = archive
        .goals
        .iter()
        .enumerate()
        .filter(|(_, g)| g.effective_day <= today)
        .max_by(|a, b| {
            a.1.effective_day
                .cmp(&b.1.effective_day)
                .then(a.0.cmp(&b.0))
        })
        .map(|(_, g)| g);
    let daily_changed = current.is_none_or(|g| {
        g.resolved_unit() != unit || g.minutes != minutes || g.pages != Some(pages)
    });
    let daily = daily_changed.then(|| GoalChange {
        id: stillleaf_core::new_id(),
        effective_day: today.clone(),
        minutes,
        pages: Some(pages),
        created_at: now,
        primary_unit: Some(unit),
    });
    let year = year_of(&today);
    let annual = (ReadingGoals::annual_target(year, &archive.events) != annual_books).then(|| {
        let mut event = AuditEvent::new(
            now,
            "annualGoalChanged",
            "Yearly books goal chosen by the reader.",
        );
        event.annual_goal = Some(AnnualGoalEvidence {
            year,
            books: annual_books,
        });
        event
    });
    store
        .set_reading_goals(daily.as_ref(), annual.as_ref(), None)
        .map_err(|e| e.to_string())
}

/// A fresh journal starts with the Mac's default: 20 pages a day (20 minutes when switched to time).
pub fn seed_default_goal(store: &mut ReadingStore, timezone: &str) -> Result<(), String> {
    if !store.archive().map_err(|e| e.to_string())?.goals.is_empty() {
        return Ok(());
    }
    let now = SwiftDate::now();
    store
        .set_goal(&GoalChange {
            id: stillleaf_core::new_id(),
            effective_day: ReadingStatistics::day_key(now, timezone),
            minutes: 20.0,
            pages: Some(20.0),
            created_at: now,
            primary_unit: Some(DailyGoalUnit::Pages),
        })
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ReadingStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ReadingStore::open(dir.path().join("history.sqlite")).unwrap();
        (dir, store)
    }

    #[test]
    fn a_fresh_journal_gets_the_macs_default_goal_once() {
        let (_dir, mut store) = store();
        seed_default_goal(&mut store, "Europe/London").unwrap();
        seed_default_goal(&mut store, "Europe/London").unwrap();
        let goals = store.archive().unwrap().goals;
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].resolved_unit(), DailyGoalUnit::Pages);
        assert_eq!(goals[0].pages, Some(20.0));
    }

    #[test]
    fn unchanged_goals_write_nothing_and_changes_write_once() {
        let (_dir, mut store) = store();
        seed_default_goal(&mut store, "UTC").unwrap();
        save_goals(&mut store, "UTC", DailyGoalUnit::Pages, 20.0, 20.0, None).unwrap();
        assert_eq!(store.archive().unwrap().goals.len(), 1);
        assert!(store
            .archive()
            .unwrap()
            .events
            .iter()
            .all(|e| e.kind != "annualGoalChanged"));
        save_goals(
            &mut store,
            "UTC",
            DailyGoalUnit::Minutes,
            30.0,
            20.0,
            Some(12),
        )
        .unwrap();
        let archive = store.archive().unwrap();
        assert_eq!(archive.goals.len(), 2);
        assert_eq!(archive.goals[1].resolved_unit(), DailyGoalUnit::Minutes);
        assert_eq!(
            archive
                .events
                .iter()
                .filter(|e| e.kind == "annualGoalChanged")
                .count(),
            1
        );
    }

    #[test]
    fn out_of_range_goals_are_refused() {
        let (_dir, mut store) = store();
        assert!(save_goals(&mut store, "UTC", DailyGoalUnit::Pages, 20.0, 20.5, None).is_err());
        assert!(save_goals(
            &mut store,
            "UTC",
            DailyGoalUnit::Minutes,
            2000.0,
            20.0,
            None
        )
        .is_err());
        assert!(save_goals(&mut store, "UTC", DailyGoalUnit::Pages, 20.0, 20.0, Some(0)).is_err());
    }
}

// --- Commands --------------------------------------------------------------------------------------

pub mod commands {
    use std::sync::Arc;

    use stillleaf_core::DailyGoalUnit;
    use tauri::{AppHandle, Manager, State};
    use tauri_plugin_dialog::DialogExt;

    use super::{save_goals, Settings, SettingsSnapshot, SyncStatus};
    use crate::library::Library;
    use crate::reader_protocol::ReaderSessions;
    use crate::tracker::Tracker;

    fn busy(app: &AppHandle) -> Vec<String> {
        app.state::<ReaderSessions>().open_editions()
    }

    #[tauri::command]
    pub fn settings_snapshot(
        settings: State<'_, Arc<Settings>>,
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
    ) -> Result<SettingsSnapshot, String> {
        settings.snapshot(&library, &tracker)
    }

    #[tauri::command]
    pub fn save_reading_goals(
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
        unit: String,
        minutes: f64,
        pages: f64,
        annual_books: Option<i64>,
    ) -> Result<(), String> {
        let unit = DailyGoalUnit::parse(&unit).ok_or("Choose pages or minutes.")?;
        let timezone = tracker.status().timezone_id;
        library.with_store(|store| save_goals(store, &timezone, unit, minutes, pages, annual_books))
    }

    #[tauri::command]
    pub fn set_tracking(
        settings: State<'_, Arc<Settings>>,
        tracker: State<'_, Arc<Tracker>>,
        enabled: bool,
    ) -> Result<(), String> {
        settings.set_tracking(enabled)?;
        tracker.set_enabled(enabled);
        Ok(())
    }

    /// Asks for the folder to sync through (one that OneDrive, iCloud for Windows or another service
    /// keeps the same on each device), then runs a first pass.
    #[tauri::command]
    pub async fn choose_sync_folder(app: AppHandle) -> Result<Option<SyncStatus>, String> {
        let Some(folder) = app
            .dialog()
            .file()
            .set_title("Choose the folder to sync through")
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let folder = folder.into_path().map_err(|e| e.to_string())?;
        let settings = app.state::<Arc<Settings>>();
        settings.set_sync_folder(Some(folder))?;
        let status = settings.sync_now(
            &app.state::<Arc<Library>>(),
            &app.state::<Arc<Tracker>>(),
            busy(&app),
        );
        Ok(Some(status))
    }

    #[tauri::command]
    pub async fn sync_now(app: AppHandle) -> Result<SyncStatus, String> {
        let settings = app.state::<Arc<Settings>>();
        Ok(settings.sync_now(
            &app.state::<Arc<Library>>(),
            &app.state::<Arc<Tracker>>(),
            busy(&app),
        ))
    }

    /// Whether Stillleaf starts (minimized) when you sign in to Windows.
    #[tauri::command]
    pub fn open_at_login(app: AppHandle) -> Result<bool, String> {
        use tauri_plugin_autostart::ManagerExt;
        app.autolaunch().is_enabled().map_err(|e| e.to_string())
    }

    /// Off by default on Windows: reading time only counts in Stillleaf's own reader, so it needs
    /// no background start. Uses this user's Run key; no administrator rights.
    #[tauri::command]
    pub fn set_open_at_login(app: AppHandle, enabled: bool) -> Result<bool, String> {
        use tauri_plugin_autostart::ManagerExt;
        let launcher = app.autolaunch();
        if enabled {
            launcher.enable().map_err(|e| e.to_string())?;
        } else {
            launcher.disable().map_err(|e| e.to_string())?;
        }
        launcher.is_enabled().map_err(|e| e.to_string())
    }

    /// Deletes all reading data on this PC, as the Mac's `deleteAllData` does: tracking turns off, the
    /// journal is emptied, imported books with their notes and highlights go to the Recycle Bin (so a
    /// mistake can still be undone there), and this PC stops syncing after taking its own copy of the
    /// journal out of the sync folder. Other devices keep their data: this is not "delete everywhere".
    #[tauri::command]
    pub fn delete_all_data(app: AppHandle) -> Result<(), String> {
        if !app.state::<ReaderSessions>().open_editions().is_empty() {
            return Err("Close the books you have open, then delete all data again.".into());
        }
        let settings = app.state::<Arc<Settings>>();
        let library = app.state::<Arc<Library>>();
        let tracker = app.state::<Arc<Tracker>>();
        settings.set_tracking(false)?;
        tracker.set_enabled(false);
        tracker.stop();
        library
            .with_store(|store| store.delete_all())
            .map_err(|e| e.to_string())?;
        tracker.rebuild()?;
        for folder in [&library.paths.publications, &library.paths.reader_state] {
            if folder.exists() {
                trash::delete(folder).map_err(|e| {
                    format!("{} could not go to the Recycle Bin: {e}", folder.display())
                })?;
            }
        }
        std::fs::create_dir_all(&library.paths.reader_state).map_err(|e| e.to_string())?;
        if library.paths.covers.exists() {
            std::fs::remove_dir_all(&library.paths.covers).map_err(|e| e.to_string())?;
        }
        if let Some(folder) = settings.sync_folder() {
            let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into());
            let _ = super::FolderSync::new(
                &folder,
                &settings.sync_memory,
                device,
                super::PLATFORM_WINDOWS,
            )
            .remove_own_data();
        }
        let _ = std::fs::remove_file(&settings.sync_memory);
        settings.set_sync_folder(None)
    }

    #[tauri::command]
    pub fn onboarding_needed(
        settings: State<'_, Arc<Settings>>,
        library: State<'_, Arc<Library>>,
    ) -> bool {
        settings.needs_onboarding(&library)
    }

    /// Closing the welcome counts as finishing it, as on the Mac.
    #[tauri::command]
    pub fn finish_onboarding(settings: State<'_, Arc<Settings>>) -> Result<(), String> {
        settings.complete_onboarding()
    }

    /// Stops syncing from this PC. Nothing is deleted, here or in the folder.
    #[tauri::command]
    pub fn stop_syncing(settings: State<'_, Arc<Settings>>) -> Result<(), String> {
        settings.set_sync_folder(None)
    }

    #[tauri::command]
    pub async fn export_history(app: AppHandle) -> Result<bool, String> {
        let Some(path) = app
            .dialog()
            .file()
            .set_title("Export reading history")
            .set_file_name("Stillleaf history.json")
            .add_filter("JSON", &["json"])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = path.into_path().map_err(|e| e.to_string())?;
        app.state::<Arc<Library>>()
            .with_store(|store| store.export_json(&path))
            .map_err(|e| e.to_string())?;
        Ok(true)
    }

    #[tauri::command]
    pub async fn export_csv(app: AppHandle) -> Result<bool, String> {
        let Some(folder) = app
            .dialog()
            .file()
            .set_title("Choose a folder for the CSV files")
            .blocking_pick_folder()
        else {
            return Ok(false);
        };
        let folder = folder.into_path().map_err(|e| e.to_string())?;
        app.state::<Arc<Library>>()
            .with_store(|store| store.export_csv(&folder))
            .map_err(|e| e.to_string())?;
        Ok(true)
    }

    #[tauri::command]
    pub async fn backup_history(app: AppHandle) -> Result<bool, String> {
        let Some(path) = app
            .dialog()
            .file()
            .set_title("Back up reading history")
            .set_file_name("Stillleaf backup.sqlite")
            .add_filter("Stillleaf backup", &["sqlite"])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = path.into_path().map_err(|e| e.to_string())?;
        app.state::<Arc<Library>>()
            .with_store(|store| store.backup(&path))
            .map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// Replaces the whole journal with a backup (from this PC or a Mac), after checking it.
    #[tauri::command]
    pub async fn restore_history(app: AppHandle) -> Result<bool, String> {
        let tracker = app.state::<Arc<Tracker>>();
        if tracker.recording() {
            return Err(
                "Close the book you are reading first, so nothing is recorded during the restore."
                    .into(),
            );
        }
        let Some(path) = app
            .dialog()
            .file()
            .set_title("Restore reading history from a backup")
            .add_filter("Stillleaf backup", &["sqlite"])
            .blocking_pick_file()
        else {
            return Ok(false);
        };
        let path = path.into_path().map_err(|e| e.to_string())?;
        app.state::<Arc<Library>>()
            .with_store(|store| store.restore(&path))
            .map_err(|e| e.to_string())?;
        tracker.rebuild()?;
        Ok(true)
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use stillleaf_core::{BookRecord, IntervalDisposition, ReadingInterval, ReadingMode};

    struct Device {
        _root: tempfile::TempDir,
        library: Arc<Library>,
        tracker: Arc<Tracker>,
        settings: Settings,
    }

    fn device(folder: &Path) -> Device {
        let root = tempfile::tempdir().unwrap();
        let library = Arc::new(Library::open(root.path()).unwrap());
        let tracker = Tracker::start(Arc::clone(&library)).unwrap();
        let settings = Settings::open(root.path());
        settings
            .set_sync_folder(Some(folder.to_path_buf()))
            .unwrap();
        Device {
            _root: root,
            library,
            tracker,
            settings,
        }
    }

    #[test]
    fn reading_on_one_pc_reaches_another_through_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let first = device(folder.path());
        let second = device(folder.path());
        let start = SwiftDate::now().adding(-3600.0);
        first.library.with_store(|store| {
            let book = BookRecord::new("manual:paper", "Field Notes", "manual", start);
            store.save_book(&book).unwrap();
            store
                .append_interval(&ReadingInterval {
                    id: stillleaf_core::new_id(),
                    session_id: stillleaf_core::new_id(),
                    book_id: book.id.clone(),
                    start,
                    end: start.adding(600.0),
                    duration: 600.0,
                    timezone_id: "UTC".into(),
                    mode: ReadingMode::Manual,
                    disposition: IntervalDisposition::Credited,
                    audio_session_id: None,
                })
                .unwrap();
        });
        let published = first
            .settings
            .sync_now(&first.library, &first.tracker, vec![]);
        assert!(!published.failed, "{}", published.message);
        let received = second
            .settings
            .sync_now(&second.library, &second.tracker, vec![]);
        assert!(!received.failed, "{}", received.message);
        assert!(
            received.message.contains("1 other device"),
            "{}",
            received.message
        );
        let intervals = second
            .library
            .with_store(|store| store.effective_intervals().unwrap());
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].duration, 600.0);
        assert!(second.library.book("manual:paper").is_some());
    }

    #[test]
    fn no_folder_means_no_pass() {
        let folder = tempfile::tempdir().unwrap();
        let only = device(folder.path());
        only.settings.set_sync_folder(None).unwrap();
        let status = only.settings.sync_now(&only.library, &only.tracker, vec![]);
        assert!(status.failed);
    }
}
