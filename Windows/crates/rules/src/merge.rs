//! Book merges: the private `MergeResolver` every BooksCore rule carries.

use std::collections::{HashMap, HashSet};

use stillleaf_core::BookMerge;

/// Follows each book's latest merge, if active, to its canonical id. Cycles stop where they
/// would revisit a book.
#[derive(Clone, Debug, Default)]
pub struct MergeResolver {
    targets: HashMap<String, String>,
}

impl MergeResolver {
    pub fn new(merges: &[BookMerge]) -> Self {
        let mut latest: HashMap<&str, usize> = HashMap::new();
        for (index, merge) in merges.iter().enumerate() {
            latest.insert(&merge.source_id, index);
        }
        let mut targets = HashMap::new();
        for (index, merge) in merges.iter().enumerate() {
            if latest.get(merge.source_id.as_str()) == Some(&index) && merge.active {
                targets.insert(merge.source_id.clone(), merge.target_id.clone());
            }
        }
        MergeResolver { targets }
    }

    pub fn resolve(&self, id: &str) -> String {
        let mut current = id;
        let mut visited: HashSet<&str> = HashSet::new();
        while let Some(next) = self.targets.get(current) {
            if !visited.insert(current) {
                break;
            }
            current = next;
        }
        current.to_owned()
    }
}
