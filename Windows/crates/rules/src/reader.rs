//! Native reader evidence and event policies (`NativeReaderPosition.swift`,
//! `ReaderEventPolicy.swift`, `ReaderProgressDeliveryGate.swift`).

use serde::{Deserialize, Serialize};
use stillleaf_core::{
    new_id, PageTurnEvidence, ProgressObservation, ReaderContentCoverage, SwiftDate,
};

/// Renderer-owned coordinates for one chapter. Chapter screen pages are never published as
/// whole-book pages or as a whole-book completion fraction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeReaderPosition {
    pub href: String,
    pub page: i64,
    pub total_pages: i64,
    pub visible_pages: i64,
    /// Missing in legacy leaf-based events. New renderer events name the full-screen unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book_offset: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book_total: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<i64>,
}

impl NativeReaderPosition {
    pub fn is_valid(&self, spine: &[String]) -> bool {
        let book_fraction = match (self.book_offset, self.book_total) {
            (None, None) => true,
            (Some(offset), Some(total)) => {
                offset >= 0 && offset <= total && total > 0 && total <= 268_435_456
            }
            _ => false,
        };
        let coverage = match (self.lower, self.upper) {
            (None, None) => true,
            _ => self.content().is_some_and(|c| c.is_valid()),
        };
        spine.contains(&self.href)
            && self.page > 0
            && self.page <= self.total_pages
            && self.total_pages <= 10_000_000
            && (1..=2).contains(&self.visible_pages)
            && (self.page_unit.is_none()
                || (self.page_unit.as_deref() == Some("screen") && self.visible_pages == 1))
            && book_fraction
            && coverage
    }

    pub fn content(&self) -> Option<ReaderContentCoverage> {
        Some(ReaderContentCoverage {
            resource: self.href.clone(),
            lower: self.lower?,
            upper: self.upper?,
        })
    }

    pub fn observation(
        &self,
        book_id: &str,
        spine: &[String],
        date: SwiftDate,
    ) -> Option<ProgressObservation> {
        if !self.is_valid(spine) {
            return None;
        }
        let chapter = spine.iter().position(|href| *href == self.href)?;
        let fraction = match (self.book_offset, self.book_total) {
            (Some(offset), Some(total)) => Some(offset as f64 / total as f64),
            _ => None,
        };
        Some(ProgressObservation {
            id: new_id(),
            book_id: book_id.to_owned(),
            observed_at: date,
            page: None,
            total_pages: None,
            fraction,
            location: Some(format!(
                "Chapter {} of {} · Page {} of {}",
                chapter + 1,
                spine.len(),
                self.page,
                self.total_pages
            )),
            source: "stillleaf-epub-location".into(),
            reliable: true,
            audio: None,
            session_id: None,
        })
    }

    pub fn forward_coverage(&self, spine: &[String]) -> Option<PageTurnEvidence> {
        if !self.is_valid(spine) {
            return None;
        }
        let content = self.content()?;
        let screen = self.page_unit.as_deref() == Some("screen");
        let pages = if screen {
            1
        } else {
            self.visible_pages.min(self.total_pages - self.page + 1)
        };
        Some(PageTurnEvidence {
            content: Some(content),
            total_pages: None,
            from_page: self.page,
            to_page: self.page + pages,
            pages_read: pages,
            visible_pages: self.visible_pages,
            layout_signature: if screen {
                "stillleaf-screen-v2"
            } else {
                "stillleaf-content-v1"
            }
            .into(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderLocator {
    pub version: i64,
    #[serde(rename = "publicationID")]
    pub publication_id: String,
    pub href: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progression: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

impl ReaderLocator {
    pub fn new(publication_id: impl Into<String>, href: impl Into<String>) -> Self {
        ReaderLocator {
            version: 1,
            publication_id: publication_id.into(),
            href: href.into(),
            anchor: None,
            progression: None,
            quote: None,
        }
    }

    pub fn is_valid(&self) -> bool {
        if !(self.version == 1
            && !self.publication_id.is_empty()
            && self.publication_id.len() <= 256
            && safe_resource(&self.href)
            && self.anchor.as_ref().map_or(0, String::len) <= 16_384
            && self.quote.as_ref().map_or(0, String::len) <= 32_768)
        {
            return false;
        }
        self.progression
            .is_none_or(|p| p.is_finite() && (0.0..=1.0).contains(&p))
    }
}

/// Locators name package resources, never external URLs or file paths.
fn safe_resource(href: &str) -> bool {
    if href.is_empty() || href.len() > 4_096 {
        return false;
    }
    let Some(decoded) = remove_percent_encoding(href) else {
        return false;
    };
    !decoded.starts_with('/')
        && !decoded.contains([':', '\\', '\0', '?', '#', '%'])
        && !decoded
            .split('/')
            .any(|segment| segment == ".." || segment == "." || segment.is_empty())
}

/// `removingPercentEncoding`: `None` for a malformed escape or bytes that are not UTF-8.
pub fn remove_percent_encoding(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let value = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            output.push(value);
            i += 3;
        } else {
            output.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(output).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReaderNavigationCause {
    Turn,
    Scroll,
    AssistiveNavigation,
    Selection,
    Restore,
    Layout,
    Jump,
    Heartbeat,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReaderNavigationEvent {
    pub document_token: String,
    pub sequence: u64,
    pub cause: ReaderNavigationCause,
    pub locator: ReaderLocator,
    pub observed_at_uptime: f64,
}

/// No pages-read field: relocation never establishes how much was read.
#[derive(Clone, Debug, PartialEq)]
pub struct AcceptedReaderNavigation {
    pub locator: ReaderLocator,
    pub counts_as_activity: bool,
}

/// Validates host-normalized renderer events. Bridge origin checks and host-owned timestamps are
/// required before calling this policy.
#[derive(Clone, Debug)]
pub struct ReaderEventPolicy {
    publication_id: String,
    document_token: String,
    opened_at_uptime: f64,
    last_sequence: Option<u64>,
}

impl ReaderEventPolicy {
    pub fn new(
        publication_id: impl Into<String>,
        document_token: impl Into<String>,
        opened_at_uptime: f64,
    ) -> Self {
        ReaderEventPolicy {
            publication_id: publication_id.into(),
            document_token: document_token.into(),
            opened_at_uptime,
            last_sequence: None,
        }
    }

    pub fn accept(
        &mut self,
        event: &ReaderNavigationEvent,
        receipt_uptime: f64,
        eligible: bool,
    ) -> Option<AcceptedReaderNavigation> {
        let ok = !self.document_token.is_empty()
            && event.document_token == self.document_token
            && event.locator.publication_id == self.publication_id
            && event.locator.is_valid()
            && self.last_sequence.is_none_or(|last| event.sequence > last)
            && self.opened_at_uptime.is_finite()
            && receipt_uptime.is_finite()
            && event.observed_at_uptime.is_finite()
            && self.opened_at_uptime >= 0.0
            && event.observed_at_uptime >= self.opened_at_uptime
            && event.observed_at_uptime <= receipt_uptime
            && receipt_uptime - event.observed_at_uptime <= 3.0;
        if !ok {
            return None;
        }
        self.last_sequence = Some(event.sequence);
        let interaction = matches!(
            event.cause,
            ReaderNavigationCause::Turn
                | ReaderNavigationCause::Scroll
                | ReaderNavigationCause::AssistiveNavigation
                | ReaderNavigationCause::Selection
        );
        Some(AcceptedReaderNavigation {
            locator: event.locator.clone(),
            counts_as_activity: eligible && interaction,
        })
    }
}

/// Bounds expensive tracking notifications without owning or discarding the latest position. The
/// host keeps the latest value and delivers it on the trailing deadline.
#[derive(Clone, Debug)]
pub struct ReaderProgressDeliveryGate {
    interval: f64,
    last_delivery: Option<f64>,
    pending: bool,
}

impl Default for ReaderProgressDeliveryGate {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl ReaderProgressDeliveryGate {
    /// Panics unless `interval` is finite and positive, as Swift's precondition does.
    pub fn new(interval: f64) -> Self {
        assert!(
            interval > 0.0 && interval.is_finite(),
            "delivery interval must be finite and positive"
        );
        ReaderProgressDeliveryGate {
            interval,
            last_delivery: None,
            pending: false,
        }
    }

    pub fn interval(&self) -> f64 {
        self.interval
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    /// Seconds until delivery is due. Repeated requests keep the original deadline.
    pub fn request(&mut self, uptime: f64) -> f64 {
        self.pending = true;
        match self.last_delivery {
            None => 0.0,
            Some(last) => (last + self.interval - uptime).max(0.0),
        }
    }

    /// Also flushes pending work before closing. An idle flush is a no-op.
    pub fn deliver(&mut self, uptime: f64) -> bool {
        if !self.pending {
            return false;
        }
        self.pending = false;
        self.last_delivery = Some(uptime);
        true
    }
}
