//! `ReaderStateSync.swift`: a book's reading place, bookmarks and highlights across devices.
//!
//! Each device publishes a [`ReaderRecord`] for an edition; [`merge`] turns this device's record and
//! the others' into the state this device should hold. The place is wherever the book was read most
//! recently; bookmarks and highlights from every device are kept, the newer version of a highlight
//! wins, and something removed on one device is removed on all. Appearance (theme, type, size) is
//! never merged: a phone and a Mac want different pages.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};
use stillleaf_core::SwiftDate;
use stillleaf_epub::EpubPublication;

use crate::json::{self, number, number_value, sorted_bytes, Object};
use crate::validation::{self, MAXIMUM_BYTES, MAXIMUM_ITEMS};
use crate::{iso8601, ReaderStateError};

/// What one device publishes for one edition: `devices/<id>/reader/<edition>.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderRecord {
    pub edition_id: String,
    /// The reader's own state document (schema 1), as the reader-state store holds it.
    pub state: Vec<u8>,
    /// When the reader last moved in this book, on whichever device that reading happened.
    pub position_at: Option<SwiftDate>,
    pub removed_bookmarks: BTreeMap<String, SwiftDate>,
    pub removed_annotations: BTreeMap<String, SwiftDate>,
}

impl ReaderRecord {
    pub fn new(
        edition_id: impl Into<String>,
        state: Vec<u8>,
        position_at: Option<SwiftDate>,
    ) -> Self {
        ReaderRecord {
            edition_id: edition_id.into(),
            state,
            position_at,
            removed_bookmarks: BTreeMap::new(),
            removed_annotations: BTreeMap::new(),
        }
    }

    /// The file a device writes for this edition. Dates are ISO-8601 text with milliseconds.
    pub fn encoded(&self) -> Result<Vec<u8>, ReaderStateError> {
        let state = json::object(&self.state).ok_or(ReaderStateError::InvalidState)?;
        let dates = |map: &BTreeMap<String, SwiftDate>| -> Value {
            Value::Object(
                map.iter()
                    .map(|(id, date)| (id.clone(), Value::String(iso8601::format(*date))))
                    .collect(),
            )
        };
        let document = json!({
            "version": 1,
            "editionId": self.edition_id,
            "state": Value::Object(state),
            "positionAt": self.position_at.map(|d| Value::String(iso8601::format(d))).unwrap_or(Value::Null),
            "removedBookmarks": dates(&self.removed_bookmarks),
            "removedAnnotations": dates(&self.removed_annotations),
        });
        Ok(sorted_bytes(&document))
    }

    /// Reads another device's file. The state inside is checked against the edition when merged.
    pub fn decode(data: &[u8]) -> Result<ReaderRecord, ReaderStateError> {
        if data.len() > MAXIMUM_BYTES + 262_144 {
            return Err(ReaderStateError::InvalidState);
        }
        let document = json::object(data).ok_or(ReaderStateError::InvalidState)?;
        // `NSNumber.intValue == 1`.
        if number(document.get("version")).map(f64::trunc) != Some(1.0) {
            return Err(ReaderStateError::InvalidState);
        }
        let (Some(edition), Some(state)) = (
            document.get("editionId").and_then(Value::as_str),
            document.get("state").and_then(Value::as_object),
        ) else {
            return Err(ReaderStateError::InvalidState);
        };
        // A map with any value that is not text is ignored whole (`as? [String: String]`); dates
        // that do not parse are dropped one by one.
        let dates = |value: Option<&Value>| -> BTreeMap<String, SwiftDate> {
            let Some(map) = value.and_then(Value::as_object) else {
                return BTreeMap::new();
            };
            if !map.values().all(Value::is_string) {
                return BTreeMap::new();
            }
            map.iter()
                .filter_map(|(id, text)| Some((id.clone(), iso8601::parse(text.as_str()?)?)))
                .collect()
        };
        Ok(ReaderRecord {
            edition_id: edition.to_owned(),
            state: sorted_bytes(&Value::Object(state.clone())),
            position_at: document
                .get("positionAt")
                .and_then(Value::as_str)
                .and_then(iso8601::parse),
            removed_bookmarks: dates(document.get("removedBookmarks")),
            removed_annotations: dates(document.get("removedAnnotations")),
        })
    }
}

/// The state this device should hold after a merge.
#[derive(Clone, Debug, PartialEq)]
pub struct MergedReaderState {
    /// The state and its place's time.
    pub record: ReaderRecord,
    /// False when this device already held exactly this.
    pub changed: bool,
}

/// What a device remembers of a state between syncs to notice what its reader removed or moved:
/// the ids of its bookmarks and highlights, and its place as comparable text.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct StateContents {
    pub bookmarks: BTreeSet<String>,
    pub annotations: BTreeSet<String>,
    pub position: Option<String>,
}

/// The contents of a state document, or `None` when it is not a JSON object.
pub fn contents(state: &[u8]) -> Option<StateContents> {
    let object = json::object(state)?;
    let ids = |key: &str| -> BTreeSet<String> {
        object
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("id")?.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let position = object
        .get("position")
        .filter(|p| p.is_object())
        .map(|p| String::from_utf8(sorted_bytes(p)).expect("JSON is UTF-8"));
    Some(StateContents {
        bookmarks: ids("bookmarks"),
        annotations: ids("annotations"),
        position,
    })
}

fn time(item: &Object, key: &str) -> SwiftDate {
    item.get(key)
        .and_then(Value::as_str)
        .and_then(iso8601::parse)
        .unwrap_or(SwiftDate::distant_past())
}

fn item_id(item: &Value) -> Option<&str> {
    item.get("id")?.as_str()
}

fn items(state: &Object, key: &str) -> Vec<Value> {
    // `as? [[String: Any]] ?? []`: an array with anything but objects counts as empty.
    match state.get(key).and_then(Value::as_array) {
        Some(list) if list.iter().all(Value::is_object) => list.clone(),
        _ => Vec::new(),
    }
}

fn merge_dates(into: &mut BTreeMap<String, SwiftDate>, other: &BTreeMap<String, SwiftDate>) {
    for (id, date) in other {
        let entry = into.entry(id.clone()).or_insert(*date);
        if *entry < *date {
            *entry = *date;
        }
    }
}

/// Merges this device's record with the others'. `None` when there is nothing valid to hold: no
/// local state and no usable copy from another device.
pub fn merge(
    local: Option<&ReaderRecord>,
    remotes: &[ReaderRecord],
    publication: &EpubPublication,
) -> Option<MergedReaderState> {
    let usable = |record: &ReaderRecord| -> Option<Object> {
        if record.edition_id != publication.id
            || validation::validate(&record.state, publication).is_err()
        {
            return None;
        }
        json::object(&record.state)
    };
    let local_state = local.and_then(usable);
    let others: Vec<(&ReaderRecord, Object)> = remotes
        .iter()
        .filter_map(|record| usable(record).map(|state| (record, state)))
        .collect();
    if local_state.is_none() && others.is_empty() {
        return None;
    }

    let past = SwiftDate::distant_past();
    let (mut state, mut position_at) = match &local_state {
        Some(state) => (state.clone(), local.and_then(|l| l.position_at)),
        None => {
            // First time this device sees the book: start from the copy read most recently (the
            // first of equals, as Swift's `max(by:)`).
            let mut newest = &others[0];
            for other in &others[1..] {
                if newest.0.position_at.unwrap_or(past) < other.0.position_at.unwrap_or(past) {
                    newest = other;
                }
            }
            (newest.1.clone(), newest.0.position_at)
        }
    };
    for (record, other) in &others {
        let Some(at) = record.position_at else {
            continue;
        };
        if at > position_at.unwrap_or(past) {
            if let Some(position) = other.get("position").filter(|p| p.is_object()) {
                state.insert("position".into(), position.clone());
                position_at = Some(at);
            }
        }
    }

    let mut gone_bookmarks = local
        .map(|l| l.removed_bookmarks.clone())
        .unwrap_or_default();
    let mut gone_annotations = local
        .map(|l| l.removed_annotations.clone())
        .unwrap_or_default();
    for (record, _) in &others {
        merge_dates(&mut gone_bookmarks, &record.removed_bookmarks);
        merge_dates(&mut gone_annotations, &record.removed_annotations);
    }

    let mut bookmarks = items(&state, "bookmarks");
    let mut bookmark_ids: BTreeSet<String> = bookmarks
        .iter()
        .filter_map(|b| item_id(b).map(str::to_owned))
        .collect();
    for (_, other) in &others {
        for item in items(other, "bookmarks") {
            if let Some(id) = item_id(&item) {
                if bookmark_ids.insert(id.to_owned()) {
                    bookmarks.push(item);
                }
            }
        }
    }
    bookmarks.retain(|item| {
        let gone = item_id(item).and_then(|id| gone_bookmarks.get(id));
        !gone.is_some_and(|at| time(item.as_object().expect("objects only"), "createdAt") <= *at)
    });

    let mut annotations = items(&state, "annotations");
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for (position, item) in annotations.iter().enumerate() {
        if let Some(id) = item_id(item) {
            index.insert(id.to_owned(), position);
        }
    }
    for (_, other) in &others {
        for item in items(other, "annotations") {
            let Some(id) = item_id(&item).map(str::to_owned) else {
                continue;
            };
            match index.get(&id) {
                Some(&at) => {
                    let newer = time(item.as_object().expect("objects only"), "updatedAt")
                        > time(
                            annotations[at].as_object().expect("objects only"),
                            "updatedAt",
                        );
                    if newer {
                        annotations[at] = item;
                    }
                }
                None => {
                    index.insert(id, annotations.len());
                    annotations.push(item);
                }
            }
        }
    }
    annotations.retain(|item| {
        let gone = item_id(item).and_then(|id| gone_annotations.get(id));
        !gone.is_some_and(|at| time(item.as_object().expect("objects only"), "updatedAt") <= *at)
    });

    // The reader's own limit; the oldest are kept, as the reader refuses to add past it.
    bookmarks.truncate(MAXIMUM_ITEMS);
    annotations.truncate(MAXIMUM_ITEMS);
    state.insert("bookmarks".into(), Value::Array(bookmarks));
    state.insert("annotations".into(), Value::Array(annotations));

    let comparable = |value: &Object| -> Value {
        let mut copy: Map<String, Value> = value.clone();
        copy.remove("revision");
        Value::Object(copy)
    };
    let changed = local_state
        .as_ref()
        .is_none_or(|l| !json::equal(&comparable(l), &comparable(&state)));
    if changed {
        // Above every revision seen, so the store accepts it and the reader treats it as newest.
        let highest = local_state
            .iter()
            .chain(others.iter().map(|(_, s)| s))
            .filter_map(|s| number(s.get("revision")))
            .fold(None, |max: Option<f64>, n| {
                Some(max.map_or(n, |m| m.max(n)))
            });
        state.insert(
            "revision".into(),
            number_value(highest.unwrap_or(0.0) + 1.0),
        );
    }
    let data = sorted_bytes(&Value::Object(state));
    validation::validate(&data, publication).ok()?;
    Some(MergedReaderState {
        record: ReaderRecord {
            edition_id: publication.id.clone(),
            state: data,
            position_at,
            removed_bookmarks: gone_bookmarks,
            removed_annotations: gone_annotations,
        },
        changed,
    })
}
