//! `ReaderStateValidation.swift`: the reader's saved state, schema 1.
//!
//! The bounds are shared with `Reader/desktop/src/reader-state.cjs` and the renderer. `fontSize` is a
//! 0.5…3 multiplier, not a percentage.

use std::collections::HashSet;

use serde_json::Value;
use stillleaf_epub::{is_edition_id, EpubPublication};

use crate::iso8601;
use crate::json::{self, number, utf16_len, Object};
use crate::ReaderStateError;

/// The longest locator context (`before`, `highlight`, `after`), in UTF-16 code units.
pub const MAXIMUM_LOCATOR_TEXT: usize = 16_384;
/// The largest state document, in bytes.
pub const MAXIMUM_BYTES: usize = 2 * 1_024 * 1_024;
/// The most bookmarks, and the most highlights, a state holds.
pub const MAXIMUM_ITEMS: usize = 2000;

const SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Appearance ids shared with the renderer's `appearance.js`. Ids are never renamed once saved.
pub const THEMES: &[&str] = &[
    "system", "original", "paper", "sepia", "calm", "focus", "quiet", "dark", "night", "white",
    "stone", "mist", "forest", "dusk", "midnight", "custom",
];
pub const FONT_FAMILIES: &[&str] = &[
    "publisher",
    "newyork",
    "sans",
    "athelas",
    "charter",
    "serif",
    "iowan",
    "palatino",
    "seravek",
    "times",
    "literata",
    "source-serif",
    "lora",
    "libre-baskerville",
    "atkinson",
    "inter",
    "nunito",
    "source-sans",
    "georgia",
    "monospace",
];
pub const MARGIN_CHOICES: &[&str] = &["narrow", "normal", "wide"];

fn integer(value: Option<&Value>, minimum: f64) -> bool {
    number(value).is_some_and(|n| n >= minimum && n <= SAFE_INTEGER && n.trunc() == n)
}

fn text(value: Option<&Value>, maximum: usize) -> bool {
    matches!(value, Some(Value::String(s)) if utf16_len(s) <= maximum)
}

fn timestamp(value: Option<&Value>) -> bool {
    text(value, 64)
        && value
            .and_then(Value::as_str)
            .and_then(iso8601::parse)
            .is_some()
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

/// An array whose every element is an object (`as? [[String: Any]]`).
fn objects(value: Option<&Value>) -> Option<Vec<&Object>> {
    value?.as_array()?.iter().map(Value::as_object).collect()
}

/// The state's revision, which must be a non-negative safe integer.
pub fn revision(data: &[u8]) -> Result<f64, ReaderStateError> {
    let value = json::object(data).ok_or(ReaderStateError::InvalidState)?;
    if !integer(value.get("revision"), 0.0) {
        return Err(ReaderStateError::InvalidState);
    }
    number(value.get("revision")).ok_or(ReaderStateError::InvalidState)
}

/// Checks a state document against schema 1 and the edition it belongs to.
pub fn validate(data: &[u8], publication: &EpubPublication) -> Result<(), ReaderStateError> {
    if check(data, publication) {
        Ok(())
    } else {
        Err(ReaderStateError::InvalidState)
    }
}

fn check(data: &[u8], publication: &EpubPublication) -> bool {
    if data.len() > MAXIMUM_BYTES || !is_edition_id(&publication.id) {
        return false;
    }
    let Some(value) = json::object(data) else {
        return false;
    };
    if number(value.get("schemaVersion")) != Some(1.0)
        || value.get("editionId").and_then(Value::as_str) != Some(publication.id.as_str())
        || !integer(value.get("revision"), 0.0)
    {
        return false;
    }
    let (Some(bookmarks), Some(annotations)) = (
        objects(value.get("bookmarks")),
        objects(value.get("annotations")),
    ) else {
        return false;
    };
    if bookmarks.len() > MAXIMUM_ITEMS || annotations.len() > MAXIMUM_ITEMS {
        return false;
    }
    let Some(preferences) = value.get("preferences").and_then(Value::as_object) else {
        return false;
    };
    if !preferences_valid(preferences) {
        return false;
    }
    let paths: HashSet<&str> = publication
        .resources
        .iter()
        .map(|r| r.path.as_str())
        .collect();
    if present(value.get("position")).is_some_and(|p| !locator(Some(p), &paths)) {
        return false;
    }
    for (kind, items) in [("bookmarks", &bookmarks), ("annotations", &annotations)] {
        let mut ids = HashSet::new();
        for item in items.iter() {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                return false;
            };
            if id.is_empty()
                || utf16_len(id) > 128
                || !ids.insert(id)
                || !locator(item.get("locator"), &paths)
                || !timestamp(item.get("createdAt"))
            {
                return false;
            }
            if kind == "bookmarks" {
                if present(item.get("label")).is_some_and(|l| !text(Some(l), 4096)) {
                    return false;
                }
            } else {
                if !timestamp(item.get("updatedAt")) {
                    return false;
                }
                for (key, maximum) in [("quote", 32_768), ("note", 65_536), ("color", 64)] {
                    if present(item.get(key)).is_some_and(|v| !text(Some(v), maximum)) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn preferences_valid(p: &Object) -> bool {
    let choice = |key: &str, allowed: &[&str]| {
        p.get(key)
            .and_then(Value::as_str)
            .is_some_and(|v| allowed.contains(&v))
    };
    if !choice("theme", THEMES) || !choice("fontFamily", FONT_FAMILIES) {
        return false;
    }
    for (key, lower, upper) in [
        ("fontSize", 0.5, 3.0),
        ("lineHeight", 1.0, 3.0),
        ("measure", 20.0, 120.0),
    ] {
        if !number(p.get(key)).is_some_and(|n| n >= lower && n <= upper) {
            return false;
        }
    }
    for key in ["scroll", "hyphens", "immersive"] {
        match p.get(key) {
            None | Some(Value::Bool(_)) => {}
            Some(Value::Null) if key == "hyphens" => {}
            Some(_) => return false,
        }
    }
    if let Some(weight) = present(p.get("fontWeight")) {
        if !number(Some(weight)).is_some_and(|n| (100.0..=1000.0).contains(&n)) {
            return false;
        }
    }
    for key in ["letterSpacing", "wordSpacing"] {
        if let Some(value) = p.get(key) {
            if !number(Some(value)).is_some_and(|n| (0.0..=1.0).contains(&n)) {
                return false;
            }
        }
    }
    for (key, lower, upper) in [("contentWidth", 40.0, 100.0), ("sideMargin", 0.0, 96.0)] {
        match p.get(key) {
            None => {}
            Some(Value::Null) if key == "sideMargin" => {}
            Some(value) if !number(Some(value)).is_some_and(|n| n >= lower && n <= upper) => {
                return false;
            }
            Some(_) => {}
        }
    }
    for key in ["backgroundColor", "textColor"] {
        if let Some(value) = present(p.get(key)) {
            let valid = value.as_str().is_some_and(|c| {
                c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
            });
            if !valid {
                return false;
            }
        }
    }
    for (key, allowed) in [
        ("textAlign", &["publisher", "start", "justify"][..]),
        ("columns", &["one", "two"][..]),
        ("margins", MARGIN_CHOICES),
        ("vines", &["margins", "off"][..]),
    ] {
        if p.contains_key(key) && !choice(key, allowed) {
            return false;
        }
    }
    true
}

fn locator(raw: Option<&Value>, paths: &HashSet<&str>) -> bool {
    let Some(raw) = raw.and_then(Value::as_object) else {
        return false;
    };
    if !raw
        .get("href")
        .and_then(Value::as_str)
        .is_some_and(|href| paths.contains(href))
    {
        return false;
    }
    if raw.get("type").is_some_and(|t| !text(Some(t), 128))
        || raw.get("title").is_some_and(|t| !text(Some(t), 4096))
    {
        return false;
    }
    if let Some(locations) = raw.get("locations") {
        let Some(locations) = locations.as_object() else {
            return false;
        };
        for key in ["progression", "totalProgression"] {
            if let Some(value) = locations.get(key) {
                if !number(Some(value)).is_some_and(|n| (0.0..=1.0).contains(&n)) {
                    return false;
                }
            }
        }
        if locations
            .get("position")
            .is_some_and(|p| !integer(Some(p), 1.0))
        {
            return false;
        }
        if let Some(fragments) = locations.get("fragments") {
            let valid = fragments.as_array().is_some_and(|items| {
                items.len() <= 20 && items.iter().all(|f| text(Some(f), 8192))
            });
            if !valid {
                return false;
            }
        }
        if locations
            .get("domRangeIndexing")
            .is_some_and(|i| i.as_str() != Some("text-nodes"))
        {
            return false;
        }
        if let Some(range) = locations.get("domRange") {
            let Some(range) = range.as_object() else {
                return false;
            };
            if !range.keys().all(|k| k == "start" || k == "end") {
                return false;
            }
            for key in ["start", "end"] {
                let Some(point) = range.get(key).and_then(Value::as_object) else {
                    return false;
                };
                if !point
                    .keys()
                    .all(|k| matches!(k.as_str(), "cssSelector" | "textNodeIndex" | "charOffset"))
                    || !text(point.get("cssSelector"), 8192)
                {
                    return false;
                }
                for offset in ["textNodeIndex", "charOffset"] {
                    if let Some(value) = point.get(offset) {
                        if !integer(Some(value), 0.0)
                            || number(Some(value)).is_none_or(|n| n > 10_000_000.0)
                        {
                            return false;
                        }
                    }
                }
            }
        }
        for key in ["cssSelector", "partialCfi"] {
            if locations.get(key).is_some_and(|v| !text(Some(v), 8192)) {
                return false;
            }
        }
    }
    if let Some(context) = raw.get("text") {
        let Some(context) = context.as_object() else {
            return false;
        };
        for key in ["before", "highlight", "after"] {
            if context
                .get(key)
                .is_some_and(|v| !text(Some(v), MAXIMUM_LOCATOR_TEXT))
            {
                return false;
            }
        }
    }
    true
}
