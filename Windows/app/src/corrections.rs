//! Correcting recorded reading, as the Mac's `AppModel` does (`editInterval`, `splitInterval`,
//! `deleteSession`). Corrections never rewrite what was recorded: they add an `IntervalCorrection` whose
//! replacements take its place, so the original stays traceable in exports. Deleting a session is the
//! exception: a privacy deletion removes it for real, and sync tells the other devices.

use stillleaf_core::{
    new_id, IntervalCorrection, IntervalDisposition, ReadingInterval, ReadingMode, ReadingStore,
    SwiftDate,
};

fn find(store: &mut ReadingStore, interval_id: &str) -> Result<ReadingInterval, String> {
    store
        .effective_intervals()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|i| i.id == interval_id)
        .ok_or_else(|| "That reading is no longer in your journal.".to_owned())
}

/// Listening time keeps its audio session id through corrections (`AppModel.isListening`).
fn audio_session(interval: &ReadingInterval) -> Option<String> {
    interval
        .audio_session_id
        .clone()
        .or_else(|| (interval.mode == ReadingMode::Listening).then(|| interval.session_id.clone()))
}

/// `editInterval`: new bounds, book or credit. Unchanged bounds keep the measured time and mode; changed
/// bounds become an explicit manual correction of the whole span.
pub fn edit(
    store: &mut ReadingStore,
    interval_id: &str,
    start: SwiftDate,
    end: SwiftDate,
    book_id: &str,
    disposition: IntervalDisposition,
) -> Result<(), String> {
    if end <= start || end > SwiftDate::now() {
        return Err("Use an end time after the start and no later than now.".into());
    }
    let interval = find(store, interval_id)?;
    let unchanged =
        (start.since(interval.start)).abs() < 0.001 && (end.since(interval.end)).abs() < 0.001;
    let revised = ReadingInterval {
        id: new_id(),
        session_id: interval.session_id.clone(),
        book_id: book_id.to_owned(),
        start,
        end,
        duration: if unchanged {
            interval.duration
        } else {
            end.since(start)
        },
        timezone_id: interval.timezone_id.clone(),
        mode: if unchanged {
            interval.mode
        } else {
            ReadingMode::Manual
        },
        disposition,
        audio_session_id: audio_session(&interval),
    };
    store
        .correct(&IntervalCorrection {
            id: new_id(),
            created_at: SwiftDate::now(),
            original_ids: vec![interval.id],
            replacements: vec![revised],
            reason: "User corrected timing, assignment or credit status.".into(),
        })
        .map_err(|e| e.to_string())
}

/// Counts or stops counting a stretch of reading without changing its times.
pub fn set_credited(
    store: &mut ReadingStore,
    interval_id: &str,
    credited: bool,
) -> Result<(), String> {
    let interval = find(store, interval_id)?;
    let disposition = if credited {
        IntervalDisposition::Credited
    } else {
        IntervalDisposition::Excluded
    };
    if interval.disposition == disposition {
        return Ok(());
    }
    let book = interval.book_id.clone();
    edit(
        store,
        interval_id,
        interval.start,
        interval.end,
        &book,
        disposition,
    )
}

/// `splitInterval`: two sessions at `at`, sharing the credited time in proportion to wall time.
pub fn split(store: &mut ReadingStore, interval_id: &str, at: SwiftDate) -> Result<(), String> {
    let interval = find(store, interval_id)?;
    if !(at > interval.start && at < interval.end) {
        return Err("Split time must be inside this interval.".into());
    }
    let fraction = at.since(interval.start) / interval.end.since(interval.start);
    let part =
        |session_id: String, start: SwiftDate, end: SwiftDate, duration: f64| ReadingInterval {
            id: new_id(),
            session_id,
            book_id: interval.book_id.clone(),
            start,
            end,
            duration,
            timezone_id: interval.timezone_id.clone(),
            mode: interval.mode,
            disposition: interval.disposition,
            audio_session_id: audio_session(&interval),
        };
    let first = part(
        interval.session_id.clone(),
        interval.start,
        at,
        interval.duration * fraction,
    );
    let second = part(
        new_id(),
        at,
        interval.end,
        interval.duration * (1.0 - fraction),
    );
    store
        .correct(&IntervalCorrection {
            id: new_id(),
            created_at: SwiftDate::now(),
            original_ids: vec![interval.id],
            replacements: vec![first, second],
            reason: "User split a reading interval into two sessions.".into(),
        })
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use stillleaf_core::BookRecord;

    fn journal() -> (tempfile::TempDir, ReadingStore, String) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ReadingStore::open(dir.path().join("history.sqlite")).unwrap();
        let start = SwiftDate::now().adding(-7200.0);
        let book = BookRecord::new("manual:a", "A", "manual", start);
        store.save_book(&book).unwrap();
        let interval = ReadingInterval {
            id: new_id(),
            session_id: new_id(),
            book_id: book.id,
            start,
            end: start.adding(3600.0),
            duration: 3000.0,
            timezone_id: "UTC".into(),
            mode: ReadingMode::Automatic,
            disposition: IntervalDisposition::Credited,
            audio_session_id: None,
        };
        store.append_interval(&interval).unwrap();
        (dir, store, interval.id)
    }

    #[test]
    fn excluding_keeps_the_times_and_the_original() {
        let (_dir, mut store, id) = journal();
        set_credited(&mut store, &id, false).unwrap();
        let effective = store.effective_intervals().unwrap();
        assert_eq!(effective.len(), 1);
        assert_eq!(effective[0].disposition, IntervalDisposition::Excluded);
        assert_eq!(
            effective[0].duration, 3000.0,
            "measured time is kept when the bounds don't change"
        );
        assert_eq!(effective[0].mode, ReadingMode::Automatic);
        assert_eq!(
            store.archive().unwrap().intervals.len(),
            1,
            "the original stays in the journal"
        );
    }

    #[test]
    fn splitting_shares_the_time_and_starts_a_new_session() {
        let (_dir, mut store, id) = journal();
        let original = store.effective_intervals().unwrap()[0].clone();
        split(&mut store, &id, original.start.adding(900.0)).unwrap();
        let effective = store.effective_intervals().unwrap();
        assert_eq!(effective.len(), 2);
        assert!((effective[0].duration - 750.0).abs() < 1e-6);
        assert!((effective[1].duration - 2250.0).abs() < 1e-6);
        assert_ne!(effective[0].session_id, effective[1].session_id);
        assert!(split(&mut store, &effective[0].id, original.end).is_err());
    }

    #[test]
    fn new_bounds_become_manual_time() {
        let (_dir, mut store, id) = journal();
        let original = store.effective_intervals().unwrap()[0].clone();
        edit(
            &mut store,
            &id,
            original.start,
            original.start.adding(600.0),
            "manual:a",
            IntervalDisposition::Credited,
        )
        .unwrap();
        let effective = store.effective_intervals().unwrap();
        assert_eq!(effective[0].duration, 600.0);
        assert_eq!(effective[0].mode, ReadingMode::Manual);
        assert!(edit(
            &mut store,
            &effective[0].id,
            original.start,
            SwiftDate::now().adding(60.0),
            "manual:a",
            IntervalDisposition::Credited
        )
        .is_err());
    }
}

pub mod commands {
    use std::sync::Arc;

    use stillleaf_core::{IntervalDisposition, SwiftDate};
    use tauri::State;

    use crate::library::Library;
    use crate::settings::Settings;
    use crate::tracker::Tracker;

    /// Every correction waits for the running session to end, then the tracker starts again from the
    /// corrected journal (the Mac's `stopForMutation` and `resetEngineAfterMutation`).
    fn correcting(
        library: &Library,
        tracker: &Tracker,
        work: impl FnOnce(&mut stillleaf_core::ReadingStore) -> Result<(), String>,
    ) -> Result<(), String> {
        if tracker.recording() {
            return Err("Close the book you're reading first.".into());
        }
        library.with_store(work)?;
        tracker.rebuild()
    }

    fn date(ms: f64) -> SwiftDate {
        SwiftDate::from_json_millis(ms)
    }

    #[tauri::command]
    pub fn delete_sessions(
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
        settings: State<'_, Arc<Settings>>,
        session_ids: Vec<String>,
    ) -> Result<(), String> {
        correcting(&library, &tracker, |store| {
            for id in &session_ids {
                store.delete_session(id).map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
        for id in &session_ids {
            settings.remember_deleted_session(id)?;
        }
        Ok(())
    }

    #[tauri::command]
    pub fn set_interval_credited(
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
        interval_id: String,
        credited: bool,
    ) -> Result<(), String> {
        correcting(&library, &tracker, |store| {
            super::set_credited(store, &interval_id, credited)
        })
    }

    #[tauri::command]
    pub fn split_interval(
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
        interval_id: String,
        at: f64,
    ) -> Result<(), String> {
        correcting(&library, &tracker, |store| {
            super::split(store, &interval_id, date(at))
        })
    }

    #[tauri::command]
    #[allow(clippy::too_many_arguments)]
    pub fn edit_interval(
        library: State<'_, Arc<Library>>,
        tracker: State<'_, Arc<Tracker>>,
        interval_id: String,
        start: f64,
        end: f64,
        book_id: String,
        credited: bool,
    ) -> Result<(), String> {
        let disposition = if credited {
            IntervalDisposition::Credited
        } else {
            IntervalDisposition::Excluded
        };
        correcting(&library, &tracker, |store| {
            super::edit(
                store,
                &interval_id,
                date(start),
                date(end),
                &book_id,
                disposition,
            )
        })
    }
}
