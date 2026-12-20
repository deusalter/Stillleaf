//! Same-work suggestions and library search (`BookIdentity.swift`, `LibraryBookMatcher.swift`).

use std::collections::HashSet;

use stillleaf_core::{BookFormat, BookRecord};

use crate::text::{fold, is_alphanumeric, localized_standard_compare};

pub struct BookIdentity;

impl BookIdentity {
    /// Same title after folding case, accents and punctuation, or one title extending the other
    /// (a series suffix) when both books name authors, with no conflicting author names. Used only
    /// to offer a link the reader confirms; nothing is merged automatically.
    pub fn same_work(a: &BookRecord, b: &BookRecord) -> bool {
        let key =
            |text: &str| -> String { fold(text).chars().filter(|c| is_alphanumeric(*c)).collect() };
        let names = |text: Option<&str>| -> HashSet<String> {
            fold(text.unwrap_or(""))
                .split(|c: char| !is_alphanumeric(c))
                .filter(|word| word.chars().count() >= 3)
                .map(str::to_owned)
                .collect()
        };
        let (left, right) = (key(&a.title), key(&b.title));
        let (authors_a, authors_b) = (names(a.author.as_deref()), names(b.author.as_deref()));
        if left.is_empty()
            || right.is_empty()
            || !(authors_a.is_empty() || authors_b.is_empty() || !authors_a.is_disjoint(&authors_b))
        {
            return false;
        }
        if left == right {
            return true;
        }
        let (short, long) = if left.chars().count() < right.chars().count() {
            (&left, &right)
        } else {
            (&right, &left)
        };
        short.chars().count() >= 8
            && long.starts_with(short.as_str())
            && !authors_a.is_empty()
            && !authors_b.is_empty()
    }
}

/// Finds the user's own books for a search box. Every word typed must appear in the title or author.
pub struct LibraryBookMatcher;

impl LibraryBookMatcher {
    pub fn matches(
        query: &str,
        books: &[BookRecord],
        formats: Option<&[BookFormat]>,
        limit: usize,
    ) -> Vec<BookRecord> {
        let folded = search_fold(query);
        let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            return vec![];
        }
        let mut scored: Vec<(u8, &BookRecord)> = books
            .iter()
            .filter_map(|book| {
                if formats.is_some_and(|f| !f.contains(&book.resolved_format())) {
                    return None;
                }
                let title = search_fold(&book.title);
                let haystack = format!(
                    "{title} {}",
                    search_fold(book.author.as_deref().unwrap_or(""))
                );
                if !words.iter().all(|w| haystack.contains(w)) {
                    return None;
                }
                let all_in_title = words.iter().all(|w| title.contains(w));
                let score = if title.starts_with(&folded) {
                    0
                } else if title.split(' ').any(|t| t.starts_with(words[0])) && all_in_title {
                    1
                } else if all_in_title {
                    2
                } else {
                    3
                };
                Some((score, book))
            })
            .collect();
        scored.sort_by(|l, r| {
            l.0.cmp(&r.0)
                .then_with(|| localized_standard_compare(&l.1.title, &r.1.title))
        });
        scored
            .into_iter()
            .take(limit)
            .map(|(_, b)| b.clone())
            .collect()
    }
}

/// Folded words joined by single spaces.
fn search_fold(text: &str) -> String {
    fold(text)
        .split(|c: char| !is_alphanumeric(c))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
