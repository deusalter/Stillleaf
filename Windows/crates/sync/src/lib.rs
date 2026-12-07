//! Reader state and folder sync for Stillleaf on Windows: ports of the Mac's
//! `ReaderStateValidation`, `ReaderStateSync`, `ReaderStateStore`, `ReaderPageMapStore`,
//! `ReaderStateTransfer` and `FolderSync`. The Mac is the reference: where this crate and
//! `Sources/` disagree, this crate is wrong.
//!
//! The folder format is described in `docs/SYNC.md`. A Windows device joins the same folder as a
//! Mac or an iPhone and publishes the platform `"windows"` ([`PLATFORM_WINDOWS`]).

mod files;
pub mod folder;
pub mod host;
pub mod iso8601;
mod json;
pub mod page_maps;
pub mod reader_sync;
pub mod state_store;
pub mod transfer;
pub mod validation;

pub use folder::{
    edition_id_of_book, Device, EditionMemory, FolderSync, FolderSyncError, Incoming, Memory,
    PassOptions, Summary, FORMAT_VERSION, PLATFORM_WINDOWS, TOMBSTONE_LIFETIME,
};
pub use host::{Edition, HookError, LibraryHooks, SyncHooks, SyncHost};
pub use page_maps::{PageMap, ReaderPageMapStore};
pub use reader_sync::{MergedReaderState, ReaderRecord, StateContents};
pub use state_store::ReaderStateStore;
pub use transfer::{
    ImportDisposition, ReaderStateImportPreview, ReaderStateTransfer, ReaderStateTransferError,
    ReaderStateTransferExport,
};

/// `ReaderStateValidation.Failure`, plus the file errors Swift lets through.
#[derive(Debug, thiserror::Error)]
pub enum ReaderStateError {
    #[error("The reader state is not valid for this book.")]
    InvalidState,
    #[error("A newer reader state is already saved for this book.")]
    StaleRevision,
    #[error("File error: {0}")]
    Io(#[from] std::io::Error),
}
