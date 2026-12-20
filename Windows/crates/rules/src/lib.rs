//! Reading rules: a port of the tracking, goal, streak, statistics and session logic in
//! `Sources/BooksCore`. The Mac is the reference: where this crate and Swift disagree, this crate
//! is wrong.
//!
//! Swift's static "namespace" enums (`ReadingStatistics`, `PageStatistics`, `ReadingGoals`, …) are
//! unit structs here with the same associated functions, so the two can be read side by side.
//! Every calendar computation goes through [`calendar::ZoneCalendar`], which reproduces
//! Foundation's Gregorian `Calendar` arithmetic (including its DST behaviour) on `SwiftDate`s.

// Swift's `guard a < b else { … }` rejects NaN. The port keeps those guards as `!(a < b)` so a NaN
// date or duration takes the same branch it does on the Mac.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod atlas;
pub mod atlas_presentation;
pub mod calendar;
pub mod completion;
pub mod coverage;
pub mod goals;
pub mod history;
pub mod identity;
pub mod manual;
pub mod merge;
pub mod navigation;
pub mod pages;
pub mod presence;
pub mod reader;
pub mod sessions;
pub mod statistics;
pub mod text;
pub mod tracking;
pub mod update_feed;

pub use atlas::{AtlasBookTime, AtlasDay, AtlasTimeSlice, HistoryAtlas};
pub use atlas_presentation::{
    AtlasDayPresentation, AtlasSessionPresentation, AtlasYearMark, AtlasYearRow, Cancelled,
    HistoryAtlasCache, HistoryAtlasKey, HistoryAtlasPeriod, HistoryAtlasRequestGate,
    HistoryAtlasSource,
};
pub use calendar::{DateInterval, LocalDateTime, ZoneCalendar};
pub use completion::ReadingCompletionDates;
pub use coverage::ReadingCoverage;
pub use goals::{DailyGoalProgress, ReadingGoalLimits, ReadingGoals};
pub use history::{BookHistory, FinishedBookEntry};
pub use identity::{BookIdentity, LibraryBookMatcher};
pub use manual::{Clock, ManualEntryIssue, ManualEntryParsing, ManualPages, ManualReadingEntry};
pub use merge::MergeResolver;
pub use navigation::{CalendarMonthCell, CalendarNavigation, CalendarScale};
pub use pages::{
    AtlasPageTotals, DailyPageTotal, PageFilter, PageSnapshot, PageStatistics, PageTurnTracker,
    ReaderPagePosition,
};
pub use presence::{
    ReadingActivityEvidence, ReadingPresencePolicy, ReadingPresenceState, ReadingTrackingSource,
};
pub use reader::{
    AcceptedReaderNavigation, NativeReaderPosition, ReaderEventPolicy, ReaderLocator,
    ReaderNavigationCause, ReaderNavigationEvent, ReaderProgressDeliveryGate,
};
pub use sessions::{ReadingSessionGroup, ReadingSessionGrouping};
pub use statistics::{DailyTotal, ReadingStatistics, StreakSummary};
pub use tracking::{TrackerSnapshot, TrackingEngine, TrackingInput};
pub use update_feed::{
    SystemVersion, UpdateAvailability, UpdateFeed, UpdateFeedError, UpdateRelease,
};
