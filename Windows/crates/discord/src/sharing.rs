//! What Stillleaf shares and when: `AppModel.publishPresence` and `refreshDiscordStatus` for the
//! built-in reader, the only reading source on Windows. The visibility rules themselves are
//! `ReadingPresencePolicy` from the rules crate.
//!
//! As on the Mac for its own reader, the card is shown only while a ready reader is the foreground
//! window and nothing stops reading (tracking off, a locked session, sleep, a dark display). Switching
//! away, closing the reader or locking clears it; 20 minutes without keyboard or mouse input expires
//! it. The built-in reader has no layout page position, so the card is in page mode with the session's
//! qualified pages and no running timestamp.

use stillleaf_core::BookRecord;
use stillleaf_rules::presence::{ReadingPresencePolicy, ReadingPresenceState};
use stillleaf_rules::tracking::TrackerSnapshot;

use crate::payload::ActivityContent;
use crate::presence::{SharingConfig, STATUS_NOT_RUNNING, STATUS_SHARED};

/// One look at the reader and the tracker.
#[derive(Clone, Copy, Debug)]
pub struct ReadingSample<'a> {
    pub snapshot: &'a TrackerSnapshot,
    /// The journal's current record of the snapshot's book; its sharing exclusion can change while
    /// the book is open.
    pub book: Option<&'a BookRecord>,
    /// The ready reader in front, only while nothing stops reading from being credited.
    pub front_book: Option<&'a BookRecord>,
    pub tracking_enabled: bool,
    /// Uptime that stops during sleep, and the uptime of the latest keyboard or mouse input.
    pub uptime: f64,
    pub latest_input: f64,
    /// Qualified pages recorded in the snapshot's session.
    pub session_pages: i64,
}

#[derive(Debug)]
pub struct SharingGlue {
    policy: ReadingPresencePolicy,
    last_input: f64,
    state: ReadingPresenceState,
    last_result: Option<String>,
}

impl Default for SharingGlue {
    fn default() -> Self {
        Self::new(ReadingPresencePolicy::default())
    }
}

impl SharingGlue {
    pub fn new(policy: ReadingPresencePolicy) -> Self {
        SharingGlue {
            policy,
            last_input: f64::NEG_INFINITY,
            state: ReadingPresenceState::Hidden,
            last_result: None,
        }
    }

    pub fn state(&self) -> ReadingPresenceState {
        self.state
    }

    /// Forgets the reading observation, so only fresh reading shows a card again.
    pub fn reset(&mut self) {
        self.policy.reset();
        self.state = ReadingPresenceState::Hidden;
    }

    /// The card to show now, if any.
    pub fn sample(
        &mut self,
        sample: &ReadingSample<'_>,
        config: &SharingConfig,
    ) -> Option<ActivityContent> {
        // Input before this sample, in any app, is not reading; only input since the last one is.
        let relevant = sample.latest_input > self.last_input + 0.05;
        self.last_input = sample.latest_input;
        if let Some(front) = sample.front_book.filter(|b| !b.tracking_excluded) {
            self.policy
                .observe(&front.id, None, relevant, sample.uptime);
        }
        let book = sample.snapshot.book.as_ref().map(|current| {
            sample
                .book
                .filter(|fresh| fresh.id == current.id)
                .unwrap_or(current)
        });
        self.state = self.policy.state(
            sample.snapshot,
            book,
            sample.tracking_enabled && config.enabled,
            sample.front_book.is_some(),
            sample.uptime,
        );
        if self.state == ReadingPresenceState::Hidden {
            return None;
        }
        let mut content = ActivityContent::new(book?.clone());
        content.elapsed = sample.snapshot.session_seconds;
        content.paused = self.state == ReadingPresenceState::Paused;
        content.pages_turned = Some(sample.session_pages);
        Some(content)
    }

    /// `rememberDiscordResult`: the last outcome worth keeping once reading stops.
    pub fn remember(&mut self, presence_status: &str) {
        let worth_keeping = presence_status == STATUS_SHARED
            || presence_status == STATUS_NOT_RUNNING
            || [
                "rejected",
                "unavailable",
                "connection closed",
                "connection lost",
            ]
            .iter()
            .any(|word| presence_status.contains(word));
        if worth_keeping {
            self.last_result = Some(presence_status.to_owned());
        }
    }

    pub fn last_result(&self) -> Option<&str> {
        self.last_result.as_deref()
    }

    /// `refreshDiscordStatus`: the line Settings shows.
    pub fn status(
        &self,
        config: &SharingConfig,
        book: Option<&BookRecord>,
        presence_status: &str,
    ) -> String {
        if !config.enabled {
            "Discord sharing is off.".into()
        } else if config.needs_application_id() {
            "Discord application ID needed.".into()
        } else if book.is_some_and(|b| b.sharing_excluded) {
            "This book is excluded from Discord sharing.".into()
        } else if self.state == ReadingPresenceState::Hidden {
            "Waiting for reading in Stillleaf.".into()
        } else {
            presence_status.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Opcode;
    use crate::presence::tests::{activity, config, nonce, Fake};
    use crate::presence::PresenceCore;
    use serde_json::json;
    use std::time::Instant;
    use stillleaf_core::{PauseReason, ReadingMode, SwiftDate, TrackerPhase};

    fn book() -> BookRecord {
        let mut book = BookRecord::new("epub:abc", "A Book", "stillleaf-epub", SwiftDate::now());
        book.author = Some("An Author".into());
        book
    }

    fn reading(book: &BookRecord) -> TrackerSnapshot {
        TrackerSnapshot {
            phase: TrackerPhase::Reading,
            book: Some(book.clone()),
            mode: ReadingMode::Automatic,
            session_id: Some("S".into()),
            session_seconds: 42.0,
            pause_reason: None,
        }
    }

    fn paused(book: &BookRecord, reason: PauseReason) -> TrackerSnapshot {
        TrackerSnapshot {
            phase: TrackerPhase::Paused,
            pause_reason: Some(reason),
            ..reading(book)
        }
    }

    fn sample<'a>(
        snapshot: &'a TrackerSnapshot,
        front: Option<&'a BookRecord>,
        uptime: f64,
        latest_input: f64,
    ) -> ReadingSample<'a> {
        ReadingSample {
            snapshot,
            book: snapshot.book.as_ref(),
            front_book: front,
            tracking_enabled: true,
            uptime,
            latest_input,
            session_pages: 5,
        }
    }

    #[test]
    fn reading_in_front_shows_page_mode_with_session_pages() {
        let book = book();
        let snapshot = reading(&book);
        let mut glue = SharingGlue::default();
        let card = glue
            .sample(&sample(&snapshot, Some(&book), 100.0, 99.0), &config())
            .unwrap();
        assert_eq!(glue.state(), ReadingPresenceState::Reading);
        assert_eq!(card.pages_turned, Some(5));
        assert!(!card.paused);
        assert_eq!(card.elapsed, 42.0);
        let prepared = crate::payload::activity(&card, "1", "", 1, 0.0).unwrap();
        let object: serde_json::Value = serde_json::from_slice(&prepared.payload).unwrap();
        assert_eq!(object["args"]["activity"]["details"], "A Book");
        assert_eq!(
            object["args"]["activity"]["state"],
            "An Author • 5 pages this session"
        );
        assert_eq!(
            glue.status(&config(), Some(&book), STATUS_SHARED),
            STATUS_SHARED
        );
    }

    #[test]
    fn switching_away_locking_or_closing_hides_at_once() {
        let book = book();
        let mut glue = SharingGlue::default();
        let snapshot = reading(&book);
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 100.0, 99.0), &config())
            .is_some());
        // Another window in front, a lock or sleep: the tracker reports no reader in front.
        for reason in [
            PauseReason::NoReadingWindow,
            PauseReason::Locked,
            PauseReason::DisplayAsleep,
            PauseReason::Disabled,
        ] {
            let away = paused(&book, reason);
            assert!(glue
                .sample(&sample(&away, None, 101.0, 99.0), &config())
                .is_none());
            assert_eq!(
                glue.status(&config(), Some(&book), STATUS_SHARED),
                "Waiting for reading in Stillleaf."
            );
        }
        // Coming back is fresh reading.
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 102.0, 99.0), &config())
            .is_some());
    }

    #[test]
    fn tracking_off_sharing_off_or_an_excluded_book_shows_nothing() {
        let book = book();
        let snapshot = reading(&book);
        let mut glue = SharingGlue::default();
        let mut off = sample(&snapshot, Some(&book), 100.0, 99.0);
        off.tracking_enabled = false;
        assert!(glue.sample(&off, &config()).is_none());

        let sharing_off = SharingConfig {
            enabled: false,
            ..config()
        };
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 100.0, 99.0), &sharing_off)
            .is_none());
        assert_eq!(
            glue.status(&sharing_off, Some(&book), ""),
            "Discord sharing is off."
        );
        let no_id = SharingConfig {
            application_id: " ".into(),
            ..config()
        };
        assert_eq!(
            glue.status(&no_id, Some(&book), ""),
            "Discord application ID needed."
        );

        // Excluded after the reader opened: the journal's fresh record wins over the snapshot's copy.
        let mut excluded = book.clone();
        excluded.sharing_excluded = true;
        let mut fresh = sample(&snapshot, Some(&book), 100.0, 99.0);
        fresh.book = Some(&excluded);
        assert!(glue.sample(&fresh, &config()).is_none());
        assert_eq!(
            glue.status(&config(), Some(&excluded), ""),
            "This book is excluded from Discord sharing."
        );

        let mut untracked = book.clone();
        untracked.tracking_excluded = true;
        let snapshot = paused(&untracked, PauseReason::ExcludedBook);
        assert!(glue
            .sample(&sample(&snapshot, Some(&untracked), 100.0, 99.0), &config())
            .is_none());
    }

    #[test]
    fn twenty_minutes_without_input_expires_and_new_input_restores() {
        let book = book();
        let snapshot = reading(&book);
        let mut glue = SharingGlue::default();
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 1_000.0, 990.0), &config())
            .is_some());
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 2_199.0, 990.0), &config())
            .is_some());
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 2_200.0, 990.0), &config())
            .is_none());
        // Polling alone never brings it back.
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 2_300.0, 990.0), &config())
            .is_none());
        assert!(glue
            .sample(&sample(&snapshot, Some(&book), 2_301.0, 2_300.5), &config())
            .is_some());
    }

    #[test]
    fn results_worth_keeping_are_remembered() {
        let mut glue = SharingGlue::default();
        glue.remember("Connecting to Discord…");
        assert_eq!(glue.last_result(), None);
        glue.remember(STATUS_NOT_RUNNING);
        assert_eq!(glue.last_result(), Some(STATUS_NOT_RUNNING));
        glue.remember("Discord activity sent; waiting for confirmation");
        glue.remember("Discord rejected activity: nope");
        assert_eq!(glue.last_result(), Some("Discord rejected activity: nope"));
        glue.remember(STATUS_SHARED);
        assert_eq!(glue.last_result(), Some(STATUS_SHARED));
    }

    #[test]
    fn a_lock_while_shared_sends_the_clear_through_the_connection() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        let mut glue = SharingGlue::default();
        let book = book();
        let snapshot = reading(&book);
        let t0 = Instant::now();

        core.update(
            glue.sample(&sample(&snapshot, Some(&book), 100.0, 99.0), &config()),
            &config(),
        );
        core.poll(t0);
        assert_eq!(server.frames()[0].opcode, Opcode::Handshake);
        server.send_json(json!({ "evt": "READY" }));
        core.poll(t0);
        let sent = server.frames();
        assert_eq!(
            activity(&sent[0])["state"],
            "An Author • 5 pages this session"
        );
        server.send_json(json!({ "cmd": "SET_ACTIVITY", "nonce": nonce(&sent[0]) }));
        core.poll(t0);
        glue.remember(core.status());
        assert_eq!(
            glue.status(&config(), Some(&book), core.status()),
            STATUS_SHARED
        );

        let locked = paused(&book, PauseReason::Locked);
        core.update(
            glue.sample(&sample(&locked, None, 101.0, 99.0), &config()),
            &config(),
        );
        core.poll(t0);
        let cleared = server.frames();
        assert_eq!(cleared.len(), 1);
        assert!(activity(&cleared[0]).is_null());
        assert_eq!(glue.last_result(), Some(STATUS_SHARED));
    }
}
