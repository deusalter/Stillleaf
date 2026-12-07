//! "Add reading": time and/or pages read away from the reader (a paper book, another app), entered by
//! hand, as the Mac's `AppModel.addManualEntry` saves them. The entry is checked with the ported
//! `ManualReadingEntry` rules and saved in one transaction, labelled manual in the journal.

use serde::Deserialize;
use stillleaf_core::{BookRecord, IntervalDisposition, ReadingStore, SwiftDate};
use stillleaf_rules::{ManualEntryIssue, ManualPages, ManualReadingEntry};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewReading {
    /// A book already in the journal, or None for a new one named by `title`.
    pub book_id: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    /// The civil day and finishing time, in the journal's calendar zone.
    pub date: String,
    pub time: String,
    pub minutes: Option<f64>,
    pub pages: Option<i64>,
    pub from_page: Option<i64>,
    pub to_page: Option<i64>,
}

/// `ManualEntryIssue.message`, in the Mac's words.
fn message(issue: ManualEntryIssue, zone: &str) -> String {
    match issue {
        ManualEntryIssue::NothingToLog => "Add some time, some pages, or both.".into(),
        ManualEntryIssue::PagesNotPositive => {
            "Pages must be at least 1, and the last page has to come after the first.".into()
        }
        ManualEntryIssue::PagesTooMany { limit } => {
            format!("That's more than {limit} pages in one entry. Split it across days.")
        }
        ManualEntryIssue::PageBeyondTotal { total } => {
            format!("This book has {total} pages, so that page doesn't exist.")
        }
        ManualEntryIssue::DurationTooLong => {
            "A single entry can be at most 24 hours. Split longer reading across days.".into()
        }
        ManualEntryIssue::InFuture => {
            "That time hasn't happened yet. Pick a time that's already passed.".into()
        }
        ManualEntryIssue::Overlaps { start, end } => format!(
            "You already have reading recorded from {}–{}. Pick a time that doesn't overlap it.",
            clock(start, zone),
            clock(end, zone)
        ),
    }
}

fn clock(date: SwiftDate, zone: &str) -> String {
    let Ok(tz) = jiff::tz::TimeZone::get(zone) else {
        return String::new();
    };
    let Ok(stamp) = jiff::Timestamp::from_microsecond((date.unix() * 1_000_000.0).round() as i64)
    else {
        return String::new();
    };
    stamp.to_zoned(tz).strftime("%-I:%M %p").to_string()
}

/// The instant a civil date and `HH:MM` name in `zone` (the earlier one when clocks go back).
fn instant(date: &str, time: &str, zone: &str) -> Result<SwiftDate, String> {
    let wrong = || "Choose a date and a finishing time.".to_owned();
    let civil: jiff::civil::DateTime = format!("{date}T{time}").parse().map_err(|_| wrong())?;
    let tz = jiff::tz::TimeZone::get(zone).map_err(|_| wrong())?;
    let zoned = civil.to_zoned(tz).map_err(|_| wrong())?;
    let stamp = zoned.timestamp();
    Ok(SwiftDate::from_unix(
        stamp.as_second() as f64 + stamp.subsec_nanosecond() as f64 / 1e9,
    ))
}

/// Checks and saves one entry. Nothing is saved when anything is wrong.
pub fn add(store: &mut ReadingStore, input: &NewReading, zone: &str) -> Result<String, String> {
    let now = SwiftDate::now();
    let archive = store.archive().map_err(|e| e.to_string())?;
    let book = match &input.book_id {
        Some(id) => archive
            .books
            .iter()
            .find(|b| &b.id == id)
            .cloned()
            .ok_or("That book is not in your journal.")?,
        None => {
            let title = input
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or("Give the book a title.")?;
            let mut book = BookRecord::new(
                format!("manual:{}", stillleaf_core::new_id()),
                title,
                "manual",
                now,
            );
            book.author = input
                .author
                .as_deref()
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(str::to_owned);
            book
        }
    };
    let end = instant(&input.date, &input.time, zone)?;
    let seconds = input.minutes.filter(|m| *m > 0.0).map_or(0.0, |m| m * 60.0);
    let pages = match (input.pages, input.from_page, input.to_page) {
        (_, Some(from), Some(to)) => Some(ManualPages::Range { from, to }),
        (Some(count), None, None) => Some(ManualPages::Count(count)),
        (None, None, None) => None,
        _ => return Err("Give both the first and the last page, or a number of pages.".into()),
    };
    // The book's last page, when something knows it: a catalogue's count, or a reader's own total.
    let total_pages = book.page_count.or_else(|| {
        archive
            .progress
            .iter()
            .filter(|p| p.book_id == book.id && p.total_pages.unwrap_or(0) > 0)
            .max_by(|a, b| {
                a.observed_at
                    .reference()
                    .total_cmp(&b.observed_at.reference())
            })
            .and_then(|p| p.total_pages)
    });
    let entry = ManualReadingEntry::new(&book.id, end, seconds, pages, total_pages, zone);
    let existing: Vec<_> = store
        .effective_intervals()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|i| i.disposition != IntervalDisposition::Excluded)
        .collect();
    if let Some(issue) = entry.issue(&existing, now) {
        return Err(message(issue, zone));
    }
    store
        .save_manual_entry(&book, &entry.records(now))
        .map_err(|e| e.to_string())?;
    Ok(book.title)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ReadingStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ReadingStore::open(dir.path().join("history.sqlite")).unwrap();
        (dir, store)
    }

    fn reading(minutes: Option<f64>, pages: Option<i64>) -> NewReading {
        NewReading {
            book_id: None,
            title: Some("Field Notes".into()),
            author: Some("A. Writer".into()),
            date: "2026-11-30".into(),
            time: "21:30".into(),
            minutes,
            pages,
            from_page: None,
            to_page: None,
        }
    }

    #[test]
    fn time_and_pages_are_saved_as_one_manual_session() {
        let (_dir, mut store) = store();
        add(&mut store, &reading(Some(30.0), Some(20)), "Europe/London").unwrap();
        let archive = store.archive().unwrap();
        assert_eq!(archive.books.len(), 1);
        assert!(archive.books[0].id.starts_with("manual:"));
        assert_eq!(archive.intervals.len(), 1);
        assert_eq!(archive.intervals[0].duration, 1800.0);
        assert_eq!(
            archive.intervals[0].mode,
            stillleaf_core::ReadingMode::Manual
        );
        // 21:30 London time on 30 November is 21:30 UTC.
        assert_eq!(
            archive.intervals[0].end,
            instant("2026-11-30", "21:30", "UTC").unwrap()
        );
        assert_eq!(
            instant("2026-07-01", "12:00", "Europe/London")
                .unwrap()
                .unix()
                + 3600.0,
            instant("2026-07-01", "12:00", "UTC").unwrap().unix()
        );
        assert!(archive
            .events
            .iter()
            .any(|e| e.page_adjustment.as_ref().is_some_and(|p| p.pages == 20)));
    }

    #[test]
    fn overlapping_time_is_refused_in_plain_words() {
        let (_dir, mut store) = store();
        add(&mut store, &reading(Some(30.0), None), "UTC").unwrap();
        let error = add(&mut store, &reading(Some(10.0), None), "UTC").unwrap_err();
        assert!(
            error.starts_with("You already have reading recorded from 9:00 PM–9:30 PM"),
            "{error}"
        );
        assert_eq!(store.archive().unwrap().intervals.len(), 1);
    }

    #[test]
    fn nothing_to_log_and_future_times_are_refused() {
        let (_dir, mut store) = store();
        assert_eq!(
            add(&mut store, &reading(None, None), "UTC").unwrap_err(),
            "Add some time, some pages, or both."
        );
        let mut future = reading(Some(5.0), None);
        future.date = "2999-01-01".into();
        assert!(add(&mut store, &future, "UTC")
            .unwrap_err()
            .contains("hasn't happened yet"));
        assert!(store.archive().unwrap().books.is_empty());
    }
}
