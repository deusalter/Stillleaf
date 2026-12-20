//! `EPUBAssetRemoval`: only a complete, verified edition is removed, after an optional verified export.

mod common;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use stillleaf_epub::{import_epub, remove_publication, ImportOutcome, RemovalError};

fn imported() -> (tempfile::TempDir, PathBuf, ImportOutcome) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("Publications");
    let outcome = import_epub(
        &common::write(directory.path(), "book.epub", &common::epub(vec![])),
        &root,
    )
    .unwrap();
    (directory, root, outcome)
}

/// Moves an edition into `<bin>/<name>`, standing in for the Recycle Bin.
fn bin(directory: &Path) -> impl Fn(&Path) -> io::Result<PathBuf> + Send + Sync + 'static {
    let bin = directory.join("Bin");
    move |edition: &Path| {
        fs::create_dir_all(&bin)?;
        let target = bin.join(edition.file_name().unwrap());
        fs::rename(edition, &target)?;
        Ok(target)
    }
}

#[test]
fn removes_a_verified_edition_after_exporting_it() {
    let (directory, root, outcome) = imported();
    let export = directory.path().join("Saved.EPUB");
    let result = remove_publication(
        &root,
        &outcome.edition_id,
        Some(&export),
        bin(directory.path()),
    )
    .unwrap();
    assert_eq!(result.publication_id, outcome.edition_id);
    assert_eq!(result.exported_original.as_deref(), Some(export.as_path()));
    assert_eq!(
        result.trashed_directory,
        directory.path().join("Bin").join(&outcome.edition_id)
    );
    assert_eq!(
        common::sha256_hex(&fs::read(&export).unwrap()),
        outcome.edition_id
    );
    assert!(common::listing(&root).is_empty());
}

#[test]
fn refuses_unsafe_requests_without_removing_anything() {
    let (directory, root, outcome) = imported();
    let id = outcome.edition_id.as_str();
    let invalid = |result: Result<_, RemovalError>| match result {
        Err(RemovalError::Invalid(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert_eq!(
        invalid(remove_publication(
            &root,
            "ABC",
            None,
            bin(directory.path())
        )),
        "Invalid managed edition identifier."
    );
    assert_eq!(
        invalid(remove_publication(
            &root,
            id,
            Some(&root.join("inside.epub")),
            bin(directory.path())
        )),
        "Save the EPUB outside Stillleaf's managed library using an .epub filename."
    );
    assert_eq!(
        invalid(remove_publication(
            &root,
            id,
            Some(&directory.path().join("book.zip")),
            bin(directory.path())
        )),
        "Save the EPUB outside Stillleaf's managed library using an .epub filename."
    );
    // An existing destination is never replaced.
    let existing = common::write(directory.path(), "existing.epub", b"mine");
    assert!(matches!(
        remove_publication(&root, id, Some(&existing), bin(directory.path())),
        Err(RemovalError::Io(_))
    ));
    assert_eq!(fs::read(&existing).unwrap(), b"mine");

    fs::write(outcome.directory.join("notes.txt"), "user data").unwrap();
    assert_eq!(
        invalid(remove_publication(&root, id, None, bin(directory.path()))),
        "The managed edition is incomplete or contains additional data; no files were removed."
    );
    fs::remove_file(outcome.directory.join("notes.txt")).unwrap();

    fs::write(outcome.directory.join("original.epub"), b"different").unwrap();
    assert_eq!(
        invalid(remove_publication(&root, id, None, bin(directory.path()))),
        "The managed original does not match this edition; no files were removed."
    );
    assert_eq!(
        common::listing(&outcome.directory),
        ["original.epub", "publication.json", "resources"]
    );
}

#[test]
fn a_failed_trash_reports_the_export() {
    let (directory, root, outcome) = imported();
    let export = directory.path().join("kept.epub");
    let error = remove_publication(&root, &outcome.edition_id, Some(&export), |_: &Path| {
        Err(io::Error::other("bin unavailable"))
    })
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("The EPUB was saved at {}, but the managed copy could not be moved to Trash: bin unavailable", export.display())
    );
    assert!(outcome.directory.exists());
}
