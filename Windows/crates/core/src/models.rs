//! The journal's rows, matching `Sources/BooksCore/Models.swift` and the typed evidence it carries.
//!
//! Field names are the Swift property names. Optionals are omitted when absent, as Swift's
//! synthesized `Codable` does, and accept an explicit `null` when read. Every enum is a closed set:
//! an unknown value fails the whole decode, which is what the Mac does too.

use crate::date::SwiftDate;
use serde::{Deserialize, Deserializer, Serialize};

macro_rules! closed_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            pub fn parse(value: &str) -> Option<Self> {
                match value { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

macro_rules! strict_deserialize {
    ($name:ident $(, legacy $old:literal => $new:ident)?) => {
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = String::deserialize(deserializer)?;
                $(if value == $old { return Ok(Self::$new); })?
                Self::parse(&value).ok_or_else(|| {
                    serde::de::Error::custom(format!(concat!("Unknown ", stringify!($name), ": {}"), value))
                })
            }
        }
    };
}

closed_enum!(ReadingMode { Automatic = "automatic", Manual = "manual", Imported = "imported", Listening = "listening" });
strict_deserialize!(ReadingMode);

closed_enum!(
    /// Old rows and exports wrote `"uncertain"`; it reads as credited so recorded time is kept.
    IntervalDisposition { Credited = "credited", Excluded = "excluded" }
);
strict_deserialize!(IntervalDisposition, legacy "uncertain" => Credited);

closed_enum!(PauseReason {
    Disabled = "disabled",
    Background = "background",
    NoReadingWindow = "noReadingWindow",
    Locked = "locked",
    DisplayAsleep = "displayAsleep",
    PermissionLost = "permissionLost",
    ExcludedBook = "excludedBook",
    Stopped = "stopped",
    CaptureFailure = "captureFailure",
    Recovery = "recovery",
    ClockDiscontinuity = "clockDiscontinuity",
});
strict_deserialize!(PauseReason);

closed_enum!(
    /// `"uncertain"` reads as reading, as on the Mac.
    TrackerPhase { Paused = "paused", Reading = "reading" }
);
strict_deserialize!(TrackerPhase, legacy "uncertain" => Reading);

closed_enum!(DailyGoalUnit { Pages = "pages", Minutes = "minutes" });
strict_deserialize!(DailyGoalUnit);

closed_enum!(BookFormat { Text = "text", Audiobook = "audiobook" });
strict_deserialize!(BookFormat);

/// Content seconds, independent of wall-clock listening time and playback rate (`AudiobookProgress`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudiobookProgress {
    pub position_seconds: f64,
    pub duration_seconds: f64,
}

impl AudiobookProgress {
    pub fn is_valid(&self) -> bool {
        self.position_seconds.is_finite()
            && self.duration_seconds.is_finite()
            && self.duration_seconds > 0.0
            && self.position_seconds >= 0.0
            && self.position_seconds <= self.duration_seconds
    }
}

/// UTF-16 offsets in a sanitized chapter (`ReaderContentCoverage`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReaderContentCoverage {
    pub resource: String,
    pub lower: i64,
    pub upper: i64,
}

impl ReaderContentCoverage {
    pub fn is_valid(&self) -> bool {
        !self.resource.is_empty()
            && self.resource.len() <= 4096
            && self.lower >= 0
            && self.upper > self.lower
            && self.upper <= 100_000_000
    }
}

/// Durable traversal evidence (`PageTurnEvidence`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageTurnEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<ReaderContentCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_pages: Option<i64>,
    pub from_page: i64,
    pub to_page: i64,
    pub pages_read: i64,
    pub visible_pages: i64,
    pub layout_signature: String,
}

/// An explicit additive page correction (`ManualPageAdjustmentEvidence`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualPageAdjustmentEvidence {
    pub pages: i64,
    pub recorded_at: SwiftDate,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_page: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_page: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookCompletionEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<SwiftDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<SwiftDate>,
    pub source: String,
    pub imported: bool,
}

/// `value: nil` on a `bookRated` event is an explicit clear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BookRatingEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
}

/// `books: nil` explicitly disables the goal for that year.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnnualGoalEvidence {
    pub year: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub books: Option<i64>,
}

/// `text: nil` on a `bookReviewed` event is an explicit clear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BookReviewEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookRecord {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub source: String,
    pub observed_at: SwiftDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_source: Option<String>,
    pub tracking_excluded: bool,
    pub sharing_excluded: bool,
    /// Missing in older archives: a text edition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<BookFormat>,
    /// A basename in the managed Audiobooks directory on the device that has the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_file_name: Option<String>,
    /// Published length for books Stillleaf cannot count itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_count: Option<i64>,
}

impl BookRecord {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        source: impl Into<String>,
        observed_at: SwiftDate,
    ) -> Self {
        BookRecord {
            id: id.into(),
            title: title.into(),
            author: None,
            source: source.into(),
            observed_at,
            cover_path: None,
            cover_source: None,
            tracking_excluded: false,
            sharing_excluded: false,
            format: None,
            audio_file_name: None,
            page_count: None,
        }
    }

    pub fn resolved_format(&self) -> BookFormat {
        self.format.unwrap_or(BookFormat::Text)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressObservation {
    pub id: String,
    #[serde(rename = "bookID")]
    pub book_id: String,
    pub observed_at: SwiftDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_pages: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub source: String,
    pub reliable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudiobookProgress>,
    #[serde(rename = "sessionID", default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingInterval {
    pub id: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "bookID")]
    pub book_id: String,
    pub start: SwiftDate,
    pub end: SwiftDate,
    /// Credited seconds; at most the wall-clock span plus two seconds.
    pub duration: f64,
    #[serde(rename = "timezoneID")]
    pub timezone_id: String,
    pub mode: ReadingMode,
    pub disposition: IntervalDisposition,
    /// Original audio evidence session, kept when a correction splits or reassigns this interval.
    #[serde(
        rename = "audioSessionID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub audio_session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalChange {
    pub id: String,
    pub effective_day: String,
    pub minutes: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<f64>,
    pub created_at: SwiftDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_unit: Option<DailyGoalUnit>,
}

impl GoalChange {
    pub fn resolved_unit(&self) -> DailyGoalUnit {
        self.primary_unit.unwrap_or(if self.pages.is_none() {
            DailyGoalUnit::Minutes
        } else {
            DailyGoalUnit::Pages
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    pub id: String,
    pub date: SwiftDate,
    pub kind: String,
    #[serde(rename = "bookID", default, skip_serializing_if = "Option::is_none")]
    pub book_id: Option<String>,
    #[serde(rename = "sessionID", default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_turn: Option<PageTurnEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_adjustment: Option<ManualPageAdjustmentEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<BookCompletionEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<BookRatingEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annual_goal: Option<AnnualGoalEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<BookReviewEvidence>,
}

impl AuditEvent {
    pub fn new(date: SwiftDate, kind: impl Into<String>, detail: impl Into<String>) -> Self {
        AuditEvent {
            id: new_id(),
            date,
            kind: kind.into(),
            book_id: None,
            session_id: None,
            detail: detail.into(),
            page_turn: None,
            page_adjustment: None,
            completion: None,
            rating: None,
            annual_goal: None,
            review: None,
        }
    }

    /// Carries evidence that needs its book to exist.
    pub fn is_typed(&self) -> bool {
        self.page_turn.is_some()
            || self.page_adjustment.is_some()
            || self.completion.is_some()
            || self.rating.is_some()
            || self.review.is_some()
    }

    /// Page evidence must sit at the end of a recorded session interval.
    pub fn is_page_event(&self) -> bool {
        self.page_turn.is_some() || self.page_adjustment.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntervalCorrection {
    pub id: String,
    pub created_at: SwiftDate,
    #[serde(rename = "originalIDs")]
    pub original_ids: Vec<String>,
    pub replacements: Vec<ReadingInterval>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookMerge {
    pub id: String,
    #[serde(rename = "sourceID")]
    pub source_id: String,
    #[serde(rename = "targetID")]
    pub target_id: String,
    pub active: bool,
    pub date: SwiftDate,
}

/// The whole journal: the JSON export, a sync device's `journal.json`, and the content of a backup.
/// Every array is always written; Swift's decoder requires each key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryArchive {
    pub version: i64,
    pub exported_at: SwiftDate,
    pub books: Vec<BookRecord>,
    pub intervals: Vec<ReadingInterval>,
    pub corrections: Vec<IntervalCorrection>,
    pub goals: Vec<GoalChange>,
    pub events: Vec<AuditEvent>,
    pub progress: Vec<ProgressObservation>,
    pub merges: Vec<BookMerge>,
}

impl HistoryArchive {
    pub const VERSION: i64 = 1;

    pub fn new(exported_at: SwiftDate) -> Self {
        HistoryArchive {
            version: Self::VERSION,
            exported_at,
            books: vec![],
            intervals: vec![],
            corrections: vec![],
            goals: vec![],
            events: vec![],
            progress: vec![],
            merges: vec![],
        }
    }

    /// Recorded intervals followed by every correction's replacements, in order.
    pub fn all_intervals(&self) -> impl Iterator<Item = &ReadingInterval> {
        self.intervals
            .iter()
            .chain(self.corrections.iter().flat_map(|c| c.replacements.iter()))
    }
}

/// A new row, session or device id: an uppercase hyphenated UUID, like `UUID().uuidString`.
pub fn new_id() -> String {
    uuid::Uuid::new_v4()
        .hyphenated()
        .encode_upper(&mut uuid::Uuid::encode_buffer())
        .to_owned()
}
