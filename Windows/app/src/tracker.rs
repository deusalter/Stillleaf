//! Credits reading time on Windows, the way the Mac's `AppModel.tick` does for its built-in reader.
//!
//! Once a second, and at once after any reader or system change, the tracker asks: is tracking on, is
//! the session unlocked, is the machine awake with its display on, and is a ready Stillleaf reader the
//! foreground window? Only then does the session advance. Elapsed time comes from uptime that stops
//! during sleep, so a sleep is a clock discontinuity rather than reading.
//!
//! Reader positions are checked (sequence, freshness, spine) before they become progress, and only a
//! forward turn in the reader in front adds page evidence, after a checkpoint of its session.

use std::collections::HashMap;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use stillleaf_core::{
    AuditEvent, BookRecord, PauseReason, ProgressObservation, ReadingStore, SwiftDate,
};
use stillleaf_platform::{is_in_front, uptime, SystemMonitor, SystemState};
use stillleaf_rules::reader::NativeReaderPosition;
use stillleaf_rules::tracking::{TrackingEngine, TrackingInput};

use crate::library::Library;

/// `TrackingEngine`'s checkpoint cadence on the Mac.
const CHECKPOINT_SECONDS: f64 = 15.0;
/// The Mac's eligibility poll while anything could be credited.
const ACTIVE_POLL: Duration = Duration::from_secs(1);
/// With no reader open and no session running, nothing can start without an event that wakes the loop.
const IDLE_POLL: Duration = Duration::from_secs(30);
/// Development smoke runs start in the background, where Windows will not give them the foreground.
/// This lets a debug build treat a ready reader as in front; release builds always ask Windows.
fn in_front(hwnd: isize) -> bool {
    #[cfg(debug_assertions)]
    if std::env::var_os("STILLLEAF_SMOKE_ASSUME_FRONT").is_some() {
        return true;
    }
    is_in_front(hwnd)
}

/// Integers above this lose precision in JavaScript, and so in a renderer sequence number.
const MAXIMUM_SEQUENCE: f64 = 9_007_199_254_740_991.0;

/// One open reader window.
struct ReaderFocus {
    hwnd: isize,
    book: BookRecord,
    spine: Vec<String>,
    ready: bool,
    last_sequence: u64,
    progress: Option<ProgressObservation>,
}

struct State {
    engine: TrackingEngine,
    readers: HashMap<String, ReaderFocus>,
    enabled: bool,
    /// Set when evidence could not be saved: no more time is credited until the app restarts, as on the Mac.
    failure: Option<String>,
}

pub struct Tracker {
    state: Mutex<State>,
    library: Arc<Library>,
    system: SystemMonitor,
    wake: Sender<()>,
}

/// The IANA zone this PC is set to, for new sessions' calendar days.
pub fn system_timezone() -> String {
    jiff::tz::TimeZone::system()
        .iana_name()
        .unwrap_or("UTC")
        .to_owned()
}

impl Tracker {
    pub fn start(library: Arc<Library>) -> Result<Arc<Tracker>, String> {
        let engine = library
            .with_store(|store| TrackingEngine::new(store, &system_timezone(), CHECKPOINT_SECONDS))
            .map_err(|e| format!("Reading time cannot be recorded: {e}"))?;
        let (wake, wakes) = channel::<()>();
        let system_wake = wake.clone();
        let system = SystemMonitor::start(move |_| {
            let _ = system_wake.send(());
        })
        .map_err(|e| format!("Windows session signals are unavailable: {e}"))?;
        let tracker = Arc::new(Tracker {
            state: Mutex::new(State {
                engine,
                readers: HashMap::new(),
                enabled: true,
                failure: None,
            }),
            library,
            system,
            wake,
        });
        let worker = Arc::clone(&tracker);
        std::thread::Builder::new()
            .name("stillleaf-tracker".into())
            .spawn(move || loop {
                let interval = if worker.idle() {
                    IDLE_POLL
                } else {
                    ACTIVE_POLL
                };
                match wakes.recv_timeout(interval) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => worker.tick(),
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(tracker)
    }

    fn idle(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.readers.is_empty() && state.engine.snapshot().session_id.is_none()
    }

    fn wake(&self) {
        let _ = self.wake.send(());
    }

    pub fn open_reader(&self, session: &str, hwnd: isize, book: BookRecord, spine: Vec<String>) {
        let focus = ReaderFocus {
            hwnd,
            book,
            spine,
            ready: false,
            last_sequence: 0,
            progress: None,
        };
        self.state
            .lock()
            .unwrap()
            .readers
            .insert(session.to_owned(), focus);
        self.wake();
    }

    pub fn close_reader(&self, session: &str) {
        let mut state = self.state.lock().unwrap();
        // A final position is still worth keeping after the window is gone.
        if let Some(progress) = state.readers.remove(session).and_then(|r| r.progress) {
            let State {
                engine, failure, ..
            } = &mut *state;
            if failure.is_none() {
                if let Err(error) = self
                    .library
                    .with_store(|store| engine.record_position(store, &progress))
                {
                    *failure = Some(error.to_string());
                }
            }
        }
        drop(state);
        self.wake();
    }

    /// Saves changed book records (tracking or sharing exclusions) and hands them to open readers of
    /// those books. Both happen under the tracker's lock: every sample saves its reader's copy of the
    /// book, so a stale copy must never outlive the save. A sample follows at once, so a book just
    /// excluded stops being credited (and leaves Discord) without waiting, as the Mac's
    /// `setBookExclusions` does.
    pub fn save_books(&self, books: &[BookRecord]) -> Result<(), String> {
        {
            let mut state = self.state.lock().unwrap();
            self.library.with_store(|store| {
                books
                    .iter()
                    .try_for_each(|book| store.save_book(book))
                    .map_err(|e| e.to_string())
            })?;
            for reader in state.readers.values_mut() {
                if let Some(book) = books.iter().find(|b| b.id == reader.book.id) {
                    reader.book = book.clone();
                }
            }
        }
        self.tick();
        Ok(())
    }

    /// Something that may change eligibility happened (focus, minimise, resume): sample now.
    pub fn nudge(&self) {
        self.wake();
    }

    /// Reader events that matter to tracking: `ready`, `position` and forward `pageTurn`.
    pub fn reader_event(&self, session: &str, event: &Value) {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            // A renderer failure is not a reader anyone is looking at.
            "error" => {
                if let Some(reader) = self.state.lock().unwrap().readers.get_mut(session) {
                    reader.ready = false;
                }
                self.wake();
            }
            "ready" => {
                if let Some(reader) = self.state.lock().unwrap().readers.get_mut(session) {
                    reader.ready = true;
                }
                self.wake();
            }
            // A forward `pageTurn` carries the place it left (`departure`) as page evidence.
            "position" | "pageTurn" => {
                let evidence = {
                    let mut state = self.state.lock().unwrap();
                    let Some(reader) = state.readers.get_mut(session) else {
                        return;
                    };
                    let Some(position) = accept_position(reader, event, kind) else {
                        return;
                    };
                    if kind == "position" {
                        reader.progress =
                            position.observation(&reader.book.id, &reader.spine, SwiftDate::now());
                        None
                    } else if reader.ready
                        && in_front(reader.hwnd)
                        && event.get("direction").and_then(Value::as_str) == Some("forward")
                    {
                        position
                            .forward_coverage(&reader.spine)
                            .map(|e| (reader.book.id.clone(), e))
                    } else {
                        None
                    }
                };
                if let Some((book_id, evidence)) = evidence {
                    self.record_coverage(&book_id, evidence);
                }
            }
            _ => {}
        }
    }

    /// `AppModel.recordNativeCoverage`: only for the book whose session is running, after a checkpoint.
    fn record_coverage(&self, book_id: &str, evidence: stillleaf_core::PageTurnEvidence) {
        let previous = {
            let state = self.state.lock().unwrap();
            let snapshot = state.engine.snapshot();
            (snapshot.book.as_ref().map(|b| b.id.as_str()) == Some(book_id))
                .then(|| snapshot.session_id.clone())
                .flatten()
        };
        self.tick();
        let Some(session_id) = previous else { return };
        let mut state = self.state.lock().unwrap();
        let State {
            engine, failure, ..
        } = &mut *state;
        if failure.is_some() {
            return;
        }
        let snapshot = engine.snapshot();
        if snapshot.session_id.as_deref() != Some(session_id.as_str())
            || snapshot.phase == stillleaf_core::TrackerPhase::Paused
            || snapshot.book.as_ref().is_none_or(|b| b.tracking_excluded)
        {
            return;
        }
        let outcome = self.library.with_store(|store| -> Result<(), stillleaf_core::ReadingStoreError> {
            let date = SwiftDate::now();
            engine.checkpoint(store, date, uptime())?;
            if engine.snapshot().phase == stillleaf_core::TrackerPhase::Paused {
                return Ok(());
            }
            let mut event = AuditEvent::new(
                date,
                "pageTurn",
                "Native sequential navigation over the supplied chapter text range; not a comprehension claim.",
            );
            event.book_id = Some(book_id.to_owned());
            event.session_id = Some(session_id.clone());
            event.page_turn = Some(evidence);
            store.append_event(&event)
        });
        if let Err(error) = outcome {
            *failure = Some(error.to_string());
        }
    }

    fn pause_reason(&self, state: &State, system: SystemState) -> Option<PauseReason> {
        if !state.enabled {
            Some(PauseReason::Disabled)
        } else if system.locked {
            Some(PauseReason::Locked)
        } else if system.suspended || !system.display_on {
            Some(PauseReason::DisplayAsleep)
        } else {
            None
        }
    }

    fn tick(&self) {
        let system = self.system.state();
        let mut state = self.state.lock().unwrap();
        if state.failure.is_some() {
            return;
        }
        let date = SwiftDate::now();
        let now = uptime();
        let input = match self.pause_reason(&state, system) {
            Some(reason) => TrackingInput::paused(date, now, reason),
            None => match state
                .readers
                .values_mut()
                .find(|r| r.ready && in_front(r.hwnd))
            {
                Some(reader) => {
                    let mut input = TrackingInput::reading(date, now, &reader.book);
                    input.progress = reader.progress.take();
                    if reader.book.tracking_excluded {
                        input.pause_reason = Some(PauseReason::ExcludedBook);
                    }
                    input
                }
                None => TrackingInput::paused(date, now, PauseReason::NoReadingWindow),
            },
        };
        let State {
            engine, failure, ..
        } = &mut *state;
        if let Err(error) = self
            .library
            .with_store(|store: &mut ReadingStore| engine.process(store, &input))
        {
            // As on the Mac: a write failure stops crediting rather than losing evidence silently.
            *failure = Some(format!(
                "Tracking stopped because evidence could not be saved: {error}"
            ));
        }
    }

    /// For the Today screen: whether a session is running now, and on which book.
    pub fn status(&self) -> TrackerStatus {
        let state = self.state.lock().unwrap();
        let snapshot = state.engine.snapshot();
        TrackerStatus {
            reading: snapshot.phase == stillleaf_core::TrackerPhase::Reading,
            book_id: snapshot.book.as_ref().map(|b| b.id.clone()),
            session_seconds: snapshot.session_seconds,
            failure: state.failure.clone(),
            timezone_id: state.engine.timezone_id().to_owned(),
        }
    }

    /// For Discord sharing (`discord.rs`): the engine's snapshot, and the ready reader in front only
    /// while nothing (tracking off, lock, sleep, a dark display, a storage failure) stops reading.
    pub fn presence(&self) -> TrackerPresence {
        let system = self.system.state();
        let state = self.state.lock().unwrap();
        let eligible = state.failure.is_none() && self.pause_reason(&state, system).is_none();
        TrackerPresence {
            snapshot: state.engine.snapshot().clone(),
            front_book: eligible
                .then(|| state.readers.values().find(|r| r.ready && in_front(r.hwnd)))
                .flatten()
                .map(|r| r.book.clone()),
            readers_open: !state.readers.is_empty(),
            tracking_enabled: state.enabled,
        }
    }

    /// Track reading on or off. Off ends the running session at once.
    pub fn set_enabled(&self, enabled: bool) {
        self.state.lock().unwrap().enabled = enabled;
        self.wake();
    }

    pub fn enabled(&self) -> bool {
        self.state.lock().unwrap().enabled
    }

    /// Whether a session is being recorded now. Sync and restore wait for it, as on the Mac.
    pub fn recording(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .engine
            .snapshot()
            .session_id
            .is_some()
    }

    /// Starts again from the journal after it was replaced (restore): watermark, progress, recovery.
    pub fn rebuild(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let timezone = state.engine.timezone_id().to_owned();
        let engine = self
            .library
            .with_store(|store| TrackingEngine::new(store, &timezone, CHECKPOINT_SECONDS))
            .map_err(|e| e.to_string())?;
        state.engine = engine;
        state.failure = None;
        Ok(())
    }

    /// Ends any running session, e.g. before the app quits.
    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        let State { engine, .. } = &mut *state;
        let _ = self.library.with_store(|store| {
            engine.stop(store, SwiftDate::now(), uptime(), PauseReason::Stopped)
        });
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerStatus {
    reading: bool,
    book_id: Option<String>,
    session_seconds: f64,
    failure: Option<String>,
    pub timezone_id: String,
}

/// What Discord sharing needs from the tracker; see `Tracker::presence`.
pub struct TrackerPresence {
    pub snapshot: stillleaf_rules::tracking::TrackerSnapshot,
    pub front_book: Option<BookRecord>,
    pub readers_open: bool,
    pub tracking_enabled: bool,
}

/// `EPUBReaderWindow.receiveProgress`: a fresh event (observed between one second ahead and three seconds
/// ago), a strictly increasing integer sequence, and a position valid for this book's spine.
fn accept_position(
    reader: &mut ReaderFocus,
    event: &Value,
    kind: &str,
) -> Option<NativeReaderPosition> {
    let observed = event.get("observedAt")?.as_f64()?;
    let age = SwiftDate::now().unix() - observed / 1000.0;
    if !observed.is_finite() || !(-1.0..=3.0).contains(&age) {
        return None;
    }
    let sequence = event.get("sequence")?.as_f64()?;
    if !(sequence > 0.0 && sequence <= MAXIMUM_SEQUENCE && sequence.fract() == 0.0)
        || sequence as u64 <= reader.last_sequence
    {
        return None;
    }
    reader.last_sequence = sequence as u64;
    let key = if kind == "position" {
        "position"
    } else {
        "departure"
    };
    let position: NativeReaderPosition = serde_json::from_value(event.get(key)?.clone()).ok()?;
    position.is_valid(&reader.spine).then_some(position)
}
