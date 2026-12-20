//! What the Mac's book details offer for one book: merging duplicate records so their reading counts
//! once (`AppModel.mergeBooks`, `unmerge`), keeping a book out of tracking or Discord
//! (`setBookExclusions`), and moving recorded reading to another book (`editInterval` with a new book
//! and the same bounds, so the measured time and mode are kept).
//!
//! Merges never rewrite history: each is a `BookMerge` row, and unmerging appends an inactive one for
//! the same pair, so the latest row for a book decides (`MergeResolver`).

use stillleaf_core::{new_id, BookFormat, BookMerge, BookRecord, ReadingStore, SwiftDate};
use stillleaf_rules::MergeResolver;

use crate::corrections;

const AUDIOBOOKS_STAY_SEPARATE: &str =
    "Keep audiobook editions separate so their audio files and content positions remain accessible.";

fn books(store: &mut ReadingStore) -> Result<(Vec<BookRecord>, Vec<BookMerge>), String> {
    let archive = store.archive().map_err(|e| e.to_string())?;
    Ok((archive.books, archive.merges))
}

fn find<'a>(books: &'a [BookRecord], id: &str) -> Result<&'a BookRecord, String> {
    books
        .iter()
        .find(|b| b.id == id)
        .ok_or_else(|| "That book is no longer in your journal.".to_owned())
}

/// The merge in force for `source_id`: its latest row, when that row is active
/// (`BookMergeResolver.activeMerges`).
fn active_merge<'a>(merges: &'a [BookMerge], source_id: &str) -> Option<&'a BookMerge> {
    merges
        .iter()
        .rev()
        .find(|m| m.source_id == source_id)
        .filter(|m| m.active)
}

/// `mergeBooks`: `source`'s reading is shown with `target`, the book that is kept.
pub fn merge(store: &mut ReadingStore, source_id: &str, target_id: &str) -> Result<(), String> {
    let (books, merges) = books(store)?;
    let source = find(&books, source_id)?;
    let target = find(&books, target_id)?;
    if source.id == target.id {
        return Err("Choose another book to merge with.".into());
    }
    if source.resolved_format() == BookFormat::Audiobook
        || target.resolved_format() == BookFormat::Audiobook
    {
        return Err(AUDIOBOOKS_STAY_SEPARATE.into());
    }
    let resolver = MergeResolver::new(&merges);
    if resolver.resolve(target_id) != target_id {
        return Err(
            "That book is already merged into another. Choose the book it shows as.".into(),
        );
    }
    if resolver.resolve(source_id) == target_id {
        return Err("These books are already merged.".into());
    }
    store
        .merge(&BookMerge {
            id: new_id(),
            source_id: source.id.clone(),
            target_id: target.id.clone(),
            active: true,
            date: SwiftDate::now(),
        })
        .map_err(|e| e.to_string())
}

/// `unmerge`: `source_id` becomes its own book again, with its own reading.
pub fn unmerge(store: &mut ReadingStore, source_id: &str) -> Result<(), String> {
    let (_, merges) = books(store)?;
    let merge = active_merge(&merges, source_id)
        .ok_or_else(|| "That book is not merged with another.".to_owned())?;
    store
        .merge(&BookMerge {
            id: new_id(),
            source_id: merge.source_id.clone(),
            target_id: merge.target_id.clone(),
            active: false,
            date: SwiftDate::now(),
        })
        .map_err(|e| e.to_string())
}

/// `setBookExclusions` for a Library entry: the book and every copy merged into it, each re-observed
/// now. A merged copy is often the edition actually open in the reader, so it follows the entry's
/// choice. Returns the changed records, for the caller to save.
pub fn exclusions(
    store: &mut ReadingStore,
    book_id: &str,
    tracking_excluded: bool,
    sharing_excluded: bool,
) -> Result<Vec<BookRecord>, String> {
    let (books, merges) = books(store)?;
    find(&books, book_id)?;
    let resolver = MergeResolver::new(&merges);
    let group = resolver.resolve(book_id);
    let now = SwiftDate::now();
    Ok(books
        .into_iter()
        .filter(|b| b.id == book_id || resolver.resolve(&b.id) == group)
        .filter(|b| {
            b.tracking_excluded != tracking_excluded || b.sharing_excluded != sharing_excluded
        })
        .map(|mut b| {
            b.observed_at = now;
            b.tracking_excluded = tracking_excluded;
            b.sharing_excluded = sharing_excluded;
            b
        })
        .collect())
}

/// Moves recorded reading to another book: each interval keeps its bounds, so `editInterval` keeps its
/// measured time, mode and credit. Returns how many intervals moved.
pub fn move_intervals(
    store: &mut ReadingStore,
    interval_ids: &[String],
    book_id: &str,
) -> Result<usize, String> {
    let (books, _) = books(store)?;
    find(&books, book_id).map_err(|_| "Choose a book in your Library.".to_owned())?;
    let effective = store.effective_intervals().map_err(|e| e.to_string())?;
    // Every interval is found before any moves, so a stale request changes nothing.
    let moving = interval_ids
        .iter()
        .map(|id| {
            effective
                .iter()
                .find(|i| &i.id == id)
                .ok_or_else(|| "That reading is no longer in your journal.".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut moved = 0;
    for interval in moving.into_iter().filter(|i| i.book_id != book_id) {
        corrections::edit(
            store,
            &interval.id,
            interval.start,
            interval.end,
            book_id,
            interval.disposition,
        )?;
        moved += 1;
    }
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;
    use stillleaf_core::{IntervalDisposition, ReadingInterval, ReadingMode};

    fn interval(book_id: &str, start: SwiftDate, seconds: f64) -> ReadingInterval {
        ReadingInterval {
            id: new_id(),
            session_id: new_id(),
            book_id: book_id.into(),
            start,
            end: start.adding(seconds + 60.0),
            duration: seconds,
            timezone_id: "UTC".into(),
            mode: ReadingMode::Automatic,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        }
    }

    /// Two copies of one book with 10 and 20 minutes read.
    fn library() -> (tempfile::TempDir, Library, ReadingInterval) {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::open(dir.path()).unwrap();
        let start = SwiftDate::now().adding(-7200.0);
        let first = interval("manual:a", start, 600.0);
        library.with_store(|store| {
            store
                .save_book(&BookRecord::new("manual:a", "Middlemarch", "manual", start))
                .unwrap();
            store
                .save_book(&BookRecord::new("manual:b", "Middlemarch", "manual", start))
                .unwrap();
            store.append_interval(&first).unwrap();
            store
                .append_interval(&interval("manual:b", start.adding(1200.0), 1200.0))
                .unwrap();
        });
        (dir, library, first)
    }

    fn entries(library: &Library) -> Vec<(String, f64, Vec<String>)> {
        let mut books: Vec<_> = library
            .snapshot()
            .unwrap()
            .books
            .into_iter()
            .map(|b| {
                (
                    b.id,
                    b.seconds,
                    b.merged.into_iter().map(|m| m.id).collect(),
                )
            })
            .collect();
        books.sort_by(|a, b| a.0.cmp(&b.0));
        books
    }

    #[test]
    fn merged_books_are_one_library_entry_until_unmerged() {
        let (_dir, library, _) = library();
        library
            .with_store(|store| merge(store, "manual:a", "manual:b"))
            .unwrap();
        assert_eq!(
            entries(&library),
            vec![("manual:b".into(), 1800.0, vec!["manual:a".into()])],
            "the kept book shows once, with both copies' time"
        );
        assert!(library
            .with_store(|store| merge(store, "manual:a", "manual:b"))
            .is_err());
        assert!(
            library
                .with_store(|store| merge(store, "manual:b", "manual:a"))
                .is_err(),
            "a merged copy cannot be a target"
        );

        library
            .with_store(|store| unmerge(store, "manual:a"))
            .unwrap();
        assert_eq!(
            entries(&library),
            vec![
                ("manual:a".into(), 600.0, vec![]),
                ("manual:b".into(), 1200.0, vec![]),
            ]
        );
        assert!(library
            .with_store(|store| unmerge(store, "manual:a"))
            .is_err());
        let merges = library.with_store(|store| store.archive().unwrap().merges);
        assert_eq!(
            merges.len(),
            2,
            "unmerging appends; the merge stays traceable"
        );
        assert!(merges[0].active && !merges[1].active);
    }

    #[test]
    fn audiobooks_are_never_merged() {
        let (_dir, library, _) = library();
        library.with_store(|store| {
            let mut audio = BookRecord::new("audio:a", "Middlemarch", "manual", SwiftDate::now());
            audio.format = Some(BookFormat::Audiobook);
            store.save_book(&audio).unwrap();
            assert_eq!(
                merge(store, "audio:a", "manual:a").unwrap_err(),
                AUDIOBOOKS_STAY_SEPARATE
            );
        });
    }

    #[test]
    fn exclusions_are_saved_for_the_book_and_its_merged_copies() {
        let (_dir, library, _) = library();
        library.with_store(|store| {
            merge(store, "manual:a", "manual:b").unwrap();
            let before = store.archive().unwrap().books;
            let changed = exclusions(store, "manual:b", true, true).unwrap();
            assert_eq!(changed.len(), 2);
            for book in &changed {
                store.save_book(book).unwrap();
            }
            let after = store.archive().unwrap().books;
            for book in &after {
                assert!(book.tracking_excluded && book.sharing_excluded);
                let old = before.iter().find(|b| b.id == book.id).unwrap();
                assert!(book.observed_at > old.observed_at, "re-observed now");
            }
            assert!(
                exclusions(store, "manual:b", true, true)
                    .unwrap()
                    .is_empty(),
                "nothing to save when nothing changes"
            );
            let changed = exclusions(store, "manual:b", false, true).unwrap();
            for book in &changed {
                store.save_book(book).unwrap();
            }
            assert!(store
                .archive()
                .unwrap()
                .books
                .iter()
                .all(|b| !b.tracking_excluded && b.sharing_excluded));
        });
    }

    #[test]
    fn moving_a_session_keeps_its_time_mode_and_credit() {
        let (_dir, library, first) = library();
        library.with_store(|store| {
            assert_eq!(
                move_intervals(store, std::slice::from_ref(&first.id), "manual:b").unwrap(),
                1
            );
            let moved = store
                .effective_intervals()
                .unwrap()
                .into_iter()
                .find(|i| i.session_id == first.session_id)
                .unwrap();
            assert_eq!(moved.book_id, "manual:b");
            assert_eq!(
                moved.duration, 600.0,
                "measured time, not the wall-clock span"
            );
            assert_eq!(moved.mode, ReadingMode::Automatic);
            assert_eq!(moved.disposition, IntervalDisposition::Credited);
            assert_eq!((moved.start, moved.end), (first.start, first.end));
            assert_eq!(
                move_intervals(store, std::slice::from_ref(&moved.id), "manual:b").unwrap(),
                0,
                "already there"
            );
            assert!(move_intervals(store, &[moved.id], "manual:zzz").is_err());
        });
        assert_eq!(
            entries(&library),
            vec![
                ("manual:a".into(), 0.0, vec![]),
                ("manual:b".into(), 1800.0, vec![]),
            ]
        );
    }
}

pub mod commands {
    use std::sync::Arc;

    use tauri::State;

    use crate::library::Library;
    use crate::tracker::Tracker;

    #[tauri::command]
    pub fn merge_books(
        library: State<'_, Arc<Library>>,
        source_id: String,
        target_id: String,
    ) -> Result<(), String> {
        library.with_store(|store| super::merge(store, &source_id, &target_id))
    }

    #[tauri::command]
    pub fn unmerge_book(library: State<'_, Arc<Library>>, source_id: String) -> Result<(), String> {
        library.with_store(|store| super::unmerge(store, &source_id))
    }

    /// Saved through the tracker, so a reader that has the book open picks up the change at once.
    #[tauri::command]
    pub fn set_book_exclusions(
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
        book_id: String,
        tracking_excluded: bool,
        sharing_excluded: bool,
    ) -> Result<(), String> {
        let changed = library.with_store(|store| {
            super::exclusions(store, &book_id, tracking_excluded, sharing_excluded)
        })?;
        tracker.save_books(&changed)
    }

    /// Like every correction, this waits for the running session to end and then starts the tracker
    /// again from the corrected journal (`corrections::commands`).
    #[tauri::command]
    pub fn move_session(
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
        interval_ids: Vec<String>,
        book_id: String,
    ) -> Result<usize, String> {
        if tracker.recording() {
            return Err("Close the book you're reading first.".into());
        }
        let moved =
            library.with_store(|store| super::move_intervals(store, &interval_ids, &book_id));
        tracker.rebuild()?;
        moved
    }
}
