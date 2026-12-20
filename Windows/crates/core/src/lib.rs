//! Stillleaf's journal rules and formats for Windows, ported from the Mac app's `BooksCore`.
//! The Mac is the reference: where this crate and `Sources/BooksCore` disagree, this crate is wrong.

pub mod codec;
pub mod date;
pub mod models;
pub mod store;

pub use date::SwiftDate;
pub use models::*;
pub use store::{
    ManualEntryRecords, ReadingStore, ReadingStoreError, SyncMergeReport, SyncTombstones,
};
