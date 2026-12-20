//! Discord-style reading presence and the tracking source (`ReadingPresencePolicy.swift`,
//! `ReadingTrackingSource.swift`).

use serde::Serialize;
use stillleaf_core::{BookRecord, PauseReason, TrackerPhase};

use crate::tracking::TrackerSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReadingPresenceState {
    Hidden,
    Reading,
    Paused,
}

/// Page metadata takes precedence over generic interaction, even when a later sample temporarily
/// omits its page label.
#[derive(Clone, Debug, Default)]
pub struct ReadingActivityEvidence {
    book_id: Option<String>,
    navigation_token: Option<String>,
}

impl ReadingActivityEvidence {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(
        &mut self,
        book_id: &str,
        navigation_token: Option<&str>,
        relevant_activity: bool,
    ) -> bool {
        let new_book = self.book_id.as_deref() != Some(book_id);
        if new_book {
            self.navigation_token = None;
        }
        let page_changed =
            navigation_token.is_some() && navigation_token != self.navigation_token.as_deref();
        let input_fallback =
            self.navigation_token.is_none() && navigation_token.is_none() && relevant_activity;
        self.book_id = Some(book_id.to_owned());
        if let Some(token) = navigation_token {
            self.navigation_token = Some(token.to_owned());
        }
        new_book || page_changed || input_fallback
    }
}

/// Visibility is independent of credited reading time. This state is ephemeral; relaunching never
/// restores a stale card from reading history.
#[derive(Clone, Debug)]
pub struct ReadingPresencePolicy {
    inactivity_timeout: f64,
    book_id: Option<String>,
    last_activity: Option<f64>,
    activity_evidence: ReadingActivityEvidence,
    last_observation: Option<f64>,
}

impl Default for ReadingPresencePolicy {
    fn default() -> Self {
        Self::new(20.0 * 60.0)
    }
}

impl ReadingPresencePolicy {
    pub fn new(inactivity_timeout: f64) -> Self {
        ReadingPresencePolicy {
            inactivity_timeout: if inactivity_timeout.is_finite() {
                inactivity_timeout.max(0.0)
            } else {
                20.0 * 60.0
            },
            book_id: None,
            last_activity: None,
            activity_evidence: ReadingActivityEvidence::new(),
            last_observation: None,
        }
    }

    pub fn inactivity_timeout(&self) -> f64 {
        self.inactivity_timeout
    }

    pub fn reset(&mut self) {
        self.book_id = None;
        self.last_activity = None;
        self.activity_evidence = ReadingActivityEvidence::new();
        self.last_observation = None;
    }

    /// Automatic sessions must supply a freshly verified foreground reader; manual sessions supply
    /// their own activity evidence. Once page metadata exists, pointer motion or an app switch
    /// cannot renew the page-turn timeout.
    pub fn observe(
        &mut self,
        book_id: &str,
        navigation_token: Option<&str>,
        relevant_activity: bool,
        uptime: f64,
    ) -> bool {
        if !uptime.is_finite() {
            self.reset();
            return false;
        }
        if self
            .last_observation
            .is_some_and(|previous| uptime < previous)
        {
            self.reset();
        }
        let activity = self
            .activity_evidence
            .observe(book_id, navigation_token, relevant_activity);
        self.book_id = Some(book_id.to_owned());
        if activity {
            self.last_activity = Some(uptime);
        }
        self.last_observation = Some(uptime);
        activity
    }

    pub fn state(
        &mut self,
        snapshot: &TrackerSnapshot,
        book: Option<&BookRecord>,
        enabled: bool,
        reader_open: bool,
        uptime: f64,
    ) -> ReadingPresenceState {
        if !reader_open {
            self.reset();
            return ReadingPresenceState::Hidden;
        }
        let Some(book) = book.filter(|b| enabled && !b.tracking_excluded && !b.sharing_excluded)
        else {
            self.reset();
            return ReadingPresenceState::Hidden;
        };
        if snapshot.phase == TrackerPhase::Paused
            && snapshot.pause_reason != Some(PauseReason::Background)
            && snapshot.pause_reason != Some(PauseReason::NoReadingWindow)
        {
            self.reset();
            return ReadingPresenceState::Hidden;
        }
        let Some(last_activity) = self
            .last_activity
            .filter(|last| uptime.is_finite() && uptime >= *last)
        else {
            self.reset();
            return ReadingPresenceState::Hidden;
        };
        // Keep the expired observation: unchanged polling must not resurrect it.
        if self.book_id.as_deref() != Some(book.id.as_str())
            || !(uptime - last_activity < self.inactivity_timeout)
        {
            return ReadingPresenceState::Hidden;
        }
        if snapshot.phase == TrackerPhase::Reading {
            ReadingPresenceState::Reading
        } else {
            ReadingPresenceState::Paused
        }
    }
}

/// Accessibility belongs to the Apple Books adapter. Native and manual reading remain eligible
/// even when that optional integration has no permission. Windows only ever resolves to
/// `Manual`, `NativeReader` or `Idle`; the Apple Books cases are kept for parity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReadingTrackingSource {
    Manual,
    NativeReader,
    AppleBooks,
    AppleBooksNeedsAccess,
    Idle,
}

impl ReadingTrackingSource {
    pub fn resolve(
        manual_reading: bool,
        native_reader_focused: bool,
        apple_books_foreground: bool,
        accessibility_granted: bool,
    ) -> Self {
        if manual_reading {
            return Self::Manual;
        }
        if native_reader_focused {
            return Self::NativeReader;
        }
        if !apple_books_foreground {
            return Self::Idle;
        }
        if accessibility_granted {
            Self::AppleBooks
        } else {
            Self::AppleBooksNeedsAccess
        }
    }
}
