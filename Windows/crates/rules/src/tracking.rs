//! The reading-time engine (`TrackingEngine.swift`, `TrackingInput`, `TrackerSnapshot`).
//!
//! The engine is platform-neutral: callers sample it about once a second with the wall clock and
//! a monotonic uptime that stops during sleep (on Windows, `QueryUnbiasedInterruptTime`). Time is
//! credited from uptime deltas only, never from wall-clock deltas, and only while consecutive
//! samples are at most five seconds apart and agree with the wall clock to within two seconds.
//! Credited time is written every `checkpoint_seconds` through
//! [`ReadingStore::append_checkpoint`], so a crash loses at most one checkpoint, and the next launch
//! records a `trackingRecovery` marker instead of guessing the lost tail.
//!
//! The store is passed to each call rather than owned, so the app can keep it behind its own lock.
//! Pass the same store every time.

use std::collections::HashMap;

use stillleaf_core::store::csv::swift_double;
use stillleaf_core::{
    new_id, AuditEvent, BookRecord, IntervalDisposition, PauseReason, ProgressObservation,
    ReadingInterval, ReadingMode, ReadingStore, ReadingStoreError, SwiftDate, TrackerPhase,
};

use crate::calendar::{max_date, time_zone};

type Result<T> = std::result::Result<T, ReadingStoreError>;

/// One sample from the platform.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackingInput {
    pub date: SwiftDate,
    /// Monotonic seconds that stop while the machine sleeps.
    pub uptime: f64,
    /// The book in the foreground reader, if any.
    pub book: Option<BookRecord>,
    pub mode: ReadingMode,
    /// Why reading is not eligible right now; `None` while it is.
    pub pause_reason: Option<PauseReason>,
    pub progress: Option<ProgressObservation>,
}

impl TrackingInput {
    pub fn new(date: SwiftDate, uptime: f64) -> Self {
        TrackingInput {
            date,
            uptime,
            book: None,
            mode: ReadingMode::Automatic,
            pause_reason: None,
            progress: None,
        }
    }

    pub fn reading(date: SwiftDate, uptime: f64, book: &BookRecord) -> Self {
        TrackingInput {
            book: Some(book.clone()),
            ..Self::new(date, uptime)
        }
    }

    pub fn paused(date: SwiftDate, uptime: f64, reason: PauseReason) -> Self {
        TrackingInput {
            pause_reason: Some(reason),
            ..Self::new(date, uptime)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackerSnapshot {
    pub phase: TrackerPhase,
    pub book: Option<BookRecord>,
    pub mode: ReadingMode,
    pub session_id: Option<String>,
    pub session_seconds: f64,
    pub pause_reason: Option<PauseReason>,
}

impl Default for TrackerSnapshot {
    fn default() -> Self {
        TrackerSnapshot {
            phase: TrackerPhase::Paused,
            book: None,
            mode: ReadingMode::Automatic,
            session_id: None,
            session_seconds: 0.0,
            pause_reason: None,
        }
    }
}

#[derive(Clone, Debug)]
struct ActiveState {
    book: BookRecord,
    mode: ReadingMode,
    session_id: String,
    timezone_id: String,
    last_date: SwiftDate,
    last_uptime: f64,
    segment_start: SwiftDate,
    segment_end: SwiftDate,
    segment_duration: f64,
    session_credited_seconds: f64,
}

#[derive(Clone, Debug)]
struct ResumeState {
    session_id: String,
    book_id: String,
    mode: ReadingMode,
    date: SwiftDate,
    uptime: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdvanceOutcome {
    Continued,
    Outage,
    ClockDiscontinuity,
}

impl AdvanceOutcome {
    fn pause_reason(self) -> PauseReason {
        match self {
            AdvanceOutcome::Continued => PauseReason::Stopped,
            AdvanceOutcome::Outage => PauseReason::CaptureFailure,
            AdvanceOutcome::ClockDiscontinuity => PauseReason::ClockDiscontinuity,
        }
    }
}

pub struct TrackingEngine {
    snapshot: TrackerSnapshot,
    checkpoint_seconds: f64,
    configured_timezone_id: String,
    active: Option<ActiveState>,
    resume: Option<ResumeState>,
    last_stored_progress: HashMap<String, String>,
    wall_clock_watermark: Option<SwiftDate>,
    clock_hold_reported: bool,
}

impl TrackingEngine {
    /// Samples further apart than this are an outage, not reading.
    pub const MAXIMUM_TICK_GAP: f64 = 5.0;
    /// A paused session resumes under the same id within this much uptime.
    pub const RESUMABLE_PAUSE: f64 = 120.0;
    pub const DEFAULT_CHECKPOINT_SECONDS: f64 = 15.0;

    /// Loads the durable watermark and progress, and marks an unfinished previous run.
    pub fn new(
        store: &mut ReadingStore,
        timezone_id: &str,
        checkpoint_seconds: f64,
    ) -> Result<Self> {
        if time_zone(timezone_id).is_none() {
            return Err(ReadingStoreError::InvalidData(format!(
                "unknown timezone {timezone_id}"
            )));
        }
        if !(checkpoint_seconds.is_finite() && checkpoint_seconds > 0.0) {
            return Err(ReadingStoreError::InvalidData(
                "checkpoint duration must be finite and positive".into(),
            ));
        }
        let wall_clock_watermark = store
            .effective_intervals()?
            .iter()
            .map(|interval| interval.end)
            .reduce(max_date);
        let mut last_stored_progress = HashMap::new();
        for observation in store.archive()?.progress {
            last_stored_progress.insert(
                observation.book_id.clone(),
                stored_progress_signature(&observation),
            );
        }
        let mut engine = TrackingEngine {
            snapshot: TrackerSnapshot::default(),
            checkpoint_seconds,
            configured_timezone_id: timezone_id.to_owned(),
            active: None,
            resume: None,
            last_stored_progress,
            wall_clock_watermark,
            clock_hold_reported: false,
        };
        engine.recover_if_needed(store)?;
        Ok(engine)
    }

    pub fn snapshot(&self) -> &TrackerSnapshot {
        &self.snapshot
    }

    pub fn timezone_id(&self) -> &str {
        &self.configured_timezone_id
    }

    /// Unknown zones are ignored, as the Swift setter does. Applies to sessions started afterwards.
    pub fn set_timezone_id(&mut self, timezone_id: &str) {
        if time_zone(timezone_id).is_some() {
            self.configured_timezone_id = timezone_id.to_owned();
        }
    }

    pub fn process(&mut self, store: &mut ReadingStore, input: &TrackingInput) -> Result<()> {
        if let Some(book) = &input.book {
            store.save_book(book)?;
        }
        if let Some(progress) = &input.progress {
            self.record_position(store, progress)?;
        }
        let eligible = input.book.is_some() && input.pause_reason.is_none();
        if let Some(mut current) = self.active.clone() {
            let same_reading = eligible
                && input.book.as_ref().is_some_and(|b| b.id == current.book.id)
                && current.mode == input.mode;
            if same_reading {
                let outcome = self.advance(store, &mut current, input.date, input.uptime, true)?;
                if outcome == AdvanceOutcome::Continued {
                    current.book = input.book.clone().unwrap_or(current.book);
                    self.update_snapshot(&current);
                    self.active = Some(current);
                    return Ok(());
                }
                // A discontinuous clock or sampling gap closes only at the last trusted sample.
                let last_date = current.last_date;
                self.active = Some(current);
                self.finish_active(store, last_date, outcome.pause_reason(), false)?;
                return self.start(store, input, None);
            }
            self.advance(store, &mut current, input.date, input.uptime, true)?;
            let last_date = current.last_date;
            self.active = Some(current);
            let reason = input.pause_reason.unwrap_or(PauseReason::Stopped);
            self.finish_active(store, last_date, reason, !eligible)?;
        }
        if eligible {
            let resumable = self.resumable_session(input);
            self.start(store, input, resumable)
        } else {
            self.snapshot.phase = TrackerPhase::Paused;
            if let Some(book) = &input.book {
                self.snapshot.book = Some(book.clone());
                self.snapshot.mode = input.mode;
            }
            self.snapshot.pause_reason = Some(input.pause_reason.unwrap_or(PauseReason::Stopped));
            Ok(())
        }
    }

    pub fn stop(
        &mut self,
        store: &mut ReadingStore,
        date: SwiftDate,
        uptime: f64,
        reason: PauseReason,
    ) -> Result<()> {
        if let Some(mut current) = self.active.clone() {
            self.advance(store, &mut current, date, uptime, true)?;
            let last_date = current.last_date;
            self.active = Some(current);
            self.finish_active(store, last_date, reason, false)?;
        }
        self.resume = None;
        self.snapshot.phase = TrackerPhase::Paused;
        self.snapshot.pause_reason = Some(reason);
        self.snapshot.session_id = None;
        Ok(())
    }

    /// Persists the active segment now, e.g. before appending page evidence for this session.
    pub fn checkpoint(
        &mut self,
        store: &mut ReadingStore,
        date: SwiftDate,
        uptime: f64,
    ) -> Result<()> {
        let Some(mut current) = self.active.clone() else {
            return Ok(());
        };
        let outcome = self.advance(store, &mut current, date, uptime, false)?;
        self.active = Some(current.clone());
        if outcome != AdvanceOutcome::Continued {
            return self.finish_active(store, current.last_date, outcome.pause_reason(), false);
        }
        let detail = checkpoint_detail(&current);
        let event_date = current.last_date;
        self.persist_segment(
            store,
            &mut current,
            "trackingCheckpoint",
            event_date,
            detail,
        )?;
        self.update_snapshot(&current);
        self.active = Some(current);
        Ok(())
    }

    /// A final reader position is useful even after its window loses focus. Persists it without
    /// advancing a tracking session; an unchanged position is stored once.
    pub fn record_position(
        &mut self,
        store: &mut ReadingStore,
        progress: &ProgressObservation,
    ) -> Result<()> {
        let signature = stored_progress_signature(progress);
        if self.last_stored_progress.get(&progress.book_id) == Some(&signature) {
            return Ok(());
        }
        store.append_progress(progress)?;
        self.last_stored_progress
            .insert(progress.book_id.clone(), signature);
        Ok(())
    }

    fn advance(
        &mut self,
        store: &mut ReadingStore,
        state: &mut ActiveState,
        date: SwiftDate,
        uptime: f64,
        automatic_checkpoint: bool,
    ) -> Result<AdvanceOutcome> {
        let monotonic_delta = uptime - state.last_uptime;
        let wall_delta = date.since(state.last_date);
        if !(monotonic_delta >= 0.0) {
            return Ok(AdvanceOutcome::ClockDiscontinuity);
        }
        if !(monotonic_delta <= Self::MAXIMUM_TICK_GAP) {
            return Ok(AdvanceOutcome::Outage);
        }
        if !(wall_delta >= 0.0
            && !(monotonic_delta > 0.0 && wall_delta <= 0.0)
            && (wall_delta - monotonic_delta).abs() <= 2.0)
        {
            return Ok(AdvanceOutcome::ClockDiscontinuity);
        }
        if state.segment_duration == 0.0 {
            state.segment_start = state.last_date;
        }
        state.segment_duration += monotonic_delta;
        state.segment_end = date;
        state.session_credited_seconds += monotonic_delta;
        if automatic_checkpoint && state.segment_duration >= self.checkpoint_seconds {
            let detail = checkpoint_detail(state);
            self.persist_segment(store, state, "trackingCheckpoint", date, detail)?;
        }
        state.last_date = date;
        state.last_uptime = uptime;
        Ok(AdvanceOutcome::Continued)
    }

    fn start(
        &mut self,
        store: &mut ReadingStore,
        input: &TrackingInput,
        reuse_session_id: Option<String>,
    ) -> Result<()> {
        let Some(book) = &input.book else {
            return Ok(());
        };
        if let Some(watermark) = self.wall_clock_watermark.filter(|w| input.date < *w) {
            if !self.clock_hold_reported {
                let mut event = AuditEvent::new(
                    input.date,
                    "trackingClockHold",
                    format!(
                        "Wall clock is earlier than durable history ending at {}; tracking remains paused.",
                        swift_double(watermark.unix())
                    ),
                );
                event.book_id = Some(book.id.clone());
                store.append_event(&event)?;
                self.clock_hold_reported = true;
            }
            self.active = None;
            self.resume = None;
            self.snapshot.phase = TrackerPhase::Paused;
            self.snapshot.book = Some(book.clone());
            self.snapshot.mode = input.mode;
            self.snapshot.session_id = None;
            self.snapshot.pause_reason = Some(PauseReason::ClockDiscontinuity);
            return Ok(());
        }
        self.clock_hold_reported = false;
        let resumed = reuse_session_id.is_some();
        let session_id = reuse_session_id.unwrap_or_else(new_id);
        let prior_credited = if resumed {
            store
                .effective_intervals()?
                .iter()
                .filter(|i| {
                    i.session_id == session_id && i.disposition == IntervalDisposition::Credited
                })
                .fold(0.0, |total, i| total + i.duration)
        } else {
            0.0
        };
        let state = ActiveState {
            book: book.clone(),
            mode: input.mode,
            session_id: session_id.clone(),
            timezone_id: self.configured_timezone_id.clone(),
            last_date: input.date,
            last_uptime: input.uptime,
            segment_start: input.date,
            segment_end: input.date,
            segment_duration: 0.0,
            session_credited_seconds: prior_credited,
        };
        let mut event = AuditEvent::new(input.date, "trackingStarted", checkpoint_detail(&state));
        event.book_id = Some(book.id.clone());
        event.session_id = Some(session_id.clone());
        store.append_checkpoint(None, &event)?;
        self.active = Some(state);
        self.resume = None;
        self.snapshot.phase = TrackerPhase::Reading;
        self.snapshot.book = Some(book.clone());
        self.snapshot.mode = input.mode;
        self.snapshot.session_id = Some(session_id);
        self.snapshot.pause_reason = None;
        self.snapshot.session_seconds = prior_credited;
        Ok(())
    }

    fn finish_active(
        &mut self,
        store: &mut ReadingStore,
        date: SwiftDate,
        reason: PauseReason,
        allow_resume: bool,
    ) -> Result<()> {
        let Some(mut state) = self.active.clone() else {
            return Ok(());
        };
        let detail = format!(
            "reason={};lastTrusted={}",
            reason.as_str(),
            swift_double(state.last_date.unix())
        );
        self.persist_segment(store, &mut state, "trackingPaused", date, detail)?;
        self.resume = allow_resume.then(|| ResumeState {
            session_id: state.session_id.clone(),
            book_id: state.book.id.clone(),
            mode: state.mode,
            date: state.last_date,
            uptime: state.last_uptime,
        });
        self.active = None;
        self.snapshot.phase = TrackerPhase::Paused;
        self.snapshot.session_id = allow_resume.then(|| state.session_id.clone());
        self.snapshot.book = Some(state.book);
        self.snapshot.mode = state.mode;
        self.snapshot.pause_reason = Some(reason);
        Ok(())
    }

    fn persist_segment(
        &mut self,
        store: &mut ReadingStore,
        state: &mut ActiveState,
        event_kind: &str,
        event_date: SwiftDate,
        event_detail: String,
    ) -> Result<()> {
        let interval = (state.segment_duration > 0.0).then(|| ReadingInterval {
            id: new_id(),
            session_id: state.session_id.clone(),
            book_id: state.book.id.clone(),
            start: state.segment_start,
            end: state.segment_end,
            duration: state.segment_duration,
            timezone_id: state.timezone_id.clone(),
            mode: state.mode,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        });
        let mut event = AuditEvent::new(event_date, event_kind, event_detail);
        event.book_id = Some(state.book.id.clone());
        event.session_id = Some(state.session_id.clone());
        store.append_checkpoint(interval.as_ref(), &event)?;
        if let Some(interval) = interval {
            self.wall_clock_watermark = Some(match self.wall_clock_watermark {
                Some(watermark) => max_date(watermark, interval.end),
                None => interval.end,
            });
        }
        state.segment_start = state.segment_end;
        state.segment_duration = 0.0;
        Ok(())
    }

    fn resumable_session(&self, input: &TrackingInput) -> Option<String> {
        let prior = self.resume.as_ref()?;
        let book = input.book.as_ref()?;
        (prior.book_id == book.id
            && prior.mode == input.mode
            && input.uptime >= prior.uptime
            && input.uptime - prior.uptime <= Self::RESUMABLE_PAUSE
            && input.date >= prior.date)
            .then(|| prior.session_id.clone())
    }

    fn update_snapshot(&mut self, state: &ActiveState) {
        self.snapshot.phase = TrackerPhase::Reading;
        self.snapshot.book = Some(state.book.clone());
        self.snapshot.mode = state.mode;
        self.snapshot.session_id = Some(state.session_id.clone());
        self.snapshot.pause_reason = None;
        self.snapshot.session_seconds = state.session_credited_seconds;
    }

    fn recover_if_needed(&mut self, store: &mut ReadingStore) -> Result<()> {
        const LIFECYCLE: [&str; 4] = [
            "trackingStarted",
            "trackingCheckpoint",
            "trackingPaused",
            "trackingRecovery",
        ];
        let archive = store.archive()?;
        let Some(last) = archive
            .events
            .iter()
            .rev()
            .find(|e| LIFECYCLE.contains(&e.kind.as_str()))
        else {
            return Ok(());
        };
        if last.kind != "trackingStarted" && last.kind != "trackingCheckpoint" {
            return Ok(());
        }
        let mut event = AuditEvent::new(
            SwiftDate::now(),
            "trackingRecovery",
            "Previous tracking state ended without a stop marker; uncheckpointed tail duration is unknown and no downtime was credited.",
        );
        event.book_id = last.book_id.clone();
        event.session_id = last.session_id.clone();
        store.append_event(&event)?;
        self.snapshot.phase = TrackerPhase::Paused;
        self.snapshot.pause_reason = Some(PauseReason::Recovery);
        Ok(())
    }
}

fn checkpoint_detail(state: &ActiveState) -> String {
    format!(
        "book={};mode={};lastTrusted={};uptime={}",
        state.book.id,
        state.mode.as_str(),
        swift_double(state.last_date.unix()),
        swift_double(state.last_uptime)
    )
}

fn navigation_signature(progress: &ProgressObservation) -> String {
    format!(
        "{}|{}|{}|{}",
        progress.page.map(|p| p.to_string()).unwrap_or_default(),
        progress
            .total_pages
            .map(|p| p.to_string())
            .unwrap_or_default(),
        progress.fraction.map(swift_double).unwrap_or_default(),
        progress.location.as_deref().unwrap_or("")
    )
}

fn stored_progress_signature(progress: &ProgressObservation) -> String {
    format!(
        "{}|{}|{}",
        navigation_signature(progress),
        progress.source,
        progress.reliable
    )
}
