//! Novel page coverage (`ReadingCoverage.swift`).

use std::collections::HashMap;

use stillleaf_core::PageTurnEvidence;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    book: String,
    session: String,
    coordinate: String,
}

/// Reconstructed from surviving durable events, rather than an ephemeral or lifetime high-water
/// mark. Pauses preserve the session; a new session may reread.
#[derive(Clone, Debug, Default)]
pub struct ReadingCoverage {
    ranges: HashMap<Key, Vec<(i64, i64)>>,
    known_totals: HashMap<Key, i64>,
    remainders: HashMap<Key, f64>,
}

impl ReadingCoverage {
    pub fn new() -> Self {
        Self::default()
    }

    /// The pages of `evidence` not already covered in this book and session.
    pub fn pages(&mut self, evidence: &PageTurnEvidence, book_id: &str, session_id: &str) -> i64 {
        let content = evidence.content.as_ref();
        let key_for = |coordinate: String| Key {
            book: book_id.to_owned(),
            session: session_id.to_owned(),
            coordinate,
        };
        let base = key_for(match content {
            Some(content) => format!("epub-text:{}", content.resource),
            None => format!("external:{}", evidence.layout_signature),
        });
        let mut key = base.clone();
        if content.is_none() {
            let total = evidence
                .total_pages
                .or_else(|| self.known_totals.get(&base).copied());
            let suffix = total.map_or_else(|| "unknown".to_owned(), |t| t.to_string());
            key = key_for(format!("{}:{}", base.coordinate, suffix));
            if let Some(total) = total {
                if !self.known_totals.contains_key(&base) {
                    // Learning a previously hidden footer total is not a new layout.
                    let unknown = key_for(format!("{}:unknown", base.coordinate));
                    if let Some(moved) = self.ranges.remove(&unknown) {
                        self.ranges.insert(key.clone(), moved);
                    }
                }
                self.known_totals.insert(base.clone(), total);
            }
        }
        let range = match content {
            Some(content) => (content.lower, content.upper),
            None => (evidence.from_page, evidence.to_page),
        };
        let existing = self.ranges.get(&key).cloned().unwrap_or_default();
        let overlap: i64 = existing
            .iter()
            .map(|r| (r.1.min(range.1) - r.0.max(range.0)).max(0))
            .sum();
        let count = (range.1 - range.0).max(0);
        let fresh = count - overlap;
        let mut items = existing;
        items.push(range);
        items.sort_by_key(|r| r.0);
        let mut merged: Vec<(i64, i64)> = vec![];
        for item in items {
            match merged.last_mut() {
                Some(last) if item.0 <= last.1 => last.1 = last.1.max(item.1),
                _ => merged.push(item),
            }
        }
        self.ranges.insert(key.clone(), merged);
        if content.is_none() {
            return fresh;
        }
        // Partially revisited screens contribute only their uncovered proportion. Carry fractions
        // within a chapter and session instead of rounding each turn up.
        let value = self.remainders.get(&key).copied().unwrap_or(0.0)
            + evidence.pages_read as f64 * fresh as f64 / count as f64;
        let whole = (value + 1e-9).floor() as i64;
        self.remainders.insert(key, (value - whole as f64).max(0.0));
        whole
    }
}
