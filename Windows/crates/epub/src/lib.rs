//! EPUB import for Stillleaf on Windows: a port of the Mac app's
//! `Sources/BooksPlatform/EPUBPublicationImporter.swift`, its portable ZIP reader,
//! `EPUBAssetRemoval.swift`, the EPUB part of `CoverCache.swift`, and the
//! `BooksCore/EPUBPublication.swift` receipt model.
//!
//! A managed edition lives at `<root>/<edition>/{original.epub, resources/, publication.json}`,
//! where `<edition>` is the lowercase hex SHA-256 of the original EPUB bytes, exactly as on the Mac.

mod cover;
mod error;
mod importer;
mod paths;
mod publication;
mod removal;
mod xml;
mod zip;

pub use cover::{publication_cover_file, CachedCover, CoverCache, COVER_SOURCE_EPUB};
pub use error::ImportError;
pub use importer::{
    adobe_font_key, bounded_xml_text, import_epub, is_edition_id, looks_like_font,
    read_publication, EpubPublicationImporter, ImportOutcome, ImportStatus, LibraryRecovery,
    Limits, PUBLICATION_WARNING, RIGHTS_FILES,
};
pub use paths::{remove_percent_encoding, safe_path};
pub use publication::{EpubNavigationLink, EpubPublication, EpubResource};
pub use removal::{remove_publication, EpubAssetRemoval, RemovalError, RemovalResult};
pub use zip::{crc32, PortableZipExtractor};
