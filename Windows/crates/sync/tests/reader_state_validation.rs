//! Port of `Tests/BooksCoreTests/ReaderStateValidationTests.swift`.

mod common;

use std::collections::BTreeSet;
use std::path::PathBuf;

use common::{bytes, publication};
use serde_json::{json, Value};
use stillleaf_epub::EpubPublication;
use stillleaf_sync::validation::{
    self, FONT_FAMILIES, MARGIN_CHOICES, MAXIMUM_BYTES, MAXIMUM_LOCATOR_TEXT, THEMES,
};

fn id() -> String {
    "a".repeat(64)
}

fn book() -> EpubPublication {
    publication(
        &id(),
        &["chapter.xhtml", "appendix.xhtml"],
        &["chapter.xhtml"],
    )
}

fn state() -> Value {
    common::state(&id())
}

fn validate(value: &Value) -> bool {
    validation::validate(&bytes(value), &book()).is_ok()
}

fn with_preferences(changes: &[(&str, Value)]) -> Value {
    let mut value = state();
    for (key, change) in changes {
        value["preferences"][*key] = change.clone();
    }
    value
}

fn repo_file(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(path)
}

#[test]
fn shared_preference_bounds_and_nonlinear_resource() {
    let mut value = state();
    value["preferences"] = json!({"theme": "dark", "fontFamily": "sans", "fontSize": 3.0, "lineHeight": 3, "measure": 120});
    value["position"] = json!({"href": "appendix.xhtml", "locations": {"progression": 1.0}});
    assert!(validate(&value));
}

#[test]
fn every_appearance_choice_is_accepted_and_unknown_ones_are_not() {
    for (key, values) in [
        ("theme", THEMES),
        ("fontFamily", FONT_FAMILIES),
        ("margins", MARGIN_CHOICES),
    ] {
        for choice in values {
            assert!(
                validate(&with_preferences(&[(key, json!(choice))])),
                "{key}={choice}"
            );
        }
        assert!(
            !validate(&with_preferences(&[(key, json!("unknown"))])),
            "{key}"
        );
    }
}

/// The renderer writes these ids; a mismatch would make every save of a new choice fail.
#[test]
fn appearance_ids_match_the_renderer() {
    let text =
        std::fs::read_to_string(repo_file("Reader/desktop/reader/src/appearance.js")).unwrap();
    let section = |start: &str, end: &str| -> String {
        let lower = text.find(start).unwrap() + start.len();
        let upper = lower + text[lower..].find(end).unwrap();
        text[lower..upper].to_owned()
    };
    let ids = |section: &str| -> BTreeSet<String> {
        section
            .split("{id:'")
            .skip(1)
            .filter_map(|rest| {
                let id: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                    .collect();
                rest[id.len()..].starts_with('\'').then_some(id)
            })
            .collect()
    };
    let set =
        |values: &[&str]| -> BTreeSet<String> { values.iter().map(|s| s.to_string()).collect() };
    let mut themes = ids(&section("export const THEMES", "export const THEME_IDS"));
    themes.insert("system".into());
    assert_eq!(themes, set(THEMES));
    assert_eq!(
        ids(&section("export const FONTS", "export const FONT_IDS")),
        set(FONT_FAMILIES)
    );
    let margins = section("export const MARGINS", "export const MARGIN_IDS");
    for choice in MARGIN_CHOICES {
        assert!(margins.contains(&format!(" {choice}:{{")), "{choice}");
    }
    assert_eq!(margins.matches(":{label:").count(), MARGIN_CHOICES.len());
}

/// The desktop host's validator (`reader-state.cjs`) lists the same ids.
#[test]
fn appearance_ids_match_the_desktop_host_validator() {
    let text = std::fs::read_to_string(repo_file("Reader/desktop/src/reader-state.cjs")).unwrap();
    let list = |name: &str| -> Vec<String> {
        let start = text.find(&format!("const {name} = [")).unwrap() + name.len() + 10;
        let end = start + text[start..].find(']').unwrap();
        text[start..end]
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    };
    assert_eq!(list("THEMES"), THEMES);
    assert_eq!(list("FONT_FAMILIES"), FONT_FAMILIES);
    assert_eq!(list("MARGINS"), MARGIN_CHOICES);
}

#[test]
fn optional_appearance_preserves_legacy_and_valid_bounds() {
    assert!(validate(&state()));
    for theme in [
        "white", "stone", "mist", "forest", "dusk", "midnight", "custom",
    ] {
        for family in [
            "literata",
            "source-serif",
            "lora",
            "libre-baskerville",
            "atkinson",
            "inter",
            "nunito",
            "source-sans",
            "georgia",
            "palatino",
            "monospace",
        ] {
            let value = with_preferences(&[
                ("theme", json!(theme)),
                ("fontFamily", json!(family)),
                ("contentWidth", json!(40)),
                ("sideMargin", json!(96)),
                ("immersive", json!(true)),
                ("backgroundColor", json!("#aBcD12")),
                ("textColor", Value::Null),
            ]);
            assert!(validate(&value), "{theme} {family}");
        }
    }
}

#[test]
fn appearance_rejects_coercion_out_of_bounds_and_css_colors() {
    let invalid = [
        ("contentWidth", json!(true)),
        ("contentWidth", json!(39.99)),
        ("contentWidth", json!(100.01)),
        ("sideMargin", json!(false)),
        ("sideMargin", json!(-0.01)),
        ("sideMargin", json!(96.01)),
        ("immersive", json!(1)),
        ("immersive", Value::Null),
        ("backgroundColor", json!("#112233\n")),
        ("textColor", json!("#fff")),
        ("textColor", json!("rgb(1,2,3)")),
        ("backgroundColor", json!("url(https://example.invalid)")),
    ];
    for (key, candidate) in invalid {
        assert!(
            !validate(&with_preferences(&[(key, candidate.clone())])),
            "{key}={candidate}"
        );
    }
}

#[test]
fn booleans_are_not_numeric_versions_or_revisions() {
    for key in ["schemaVersion", "revision"] {
        let mut value = state();
        value[key] = json!(true);
        assert!(!validate(&value), "{key}");
    }
    let mut value = state();
    value["revision"] = json!(9_007_199_254_740_992.0);
    assert!(!validate(&value));
}

#[test]
fn edition_and_locator_fields_must_match_contract() {
    let mut value = state();
    value["editionId"] = json!("wrong");
    assert!(!validate(&value));
    for locator in [
        json!({"href": "../outside"}),
        json!({"href": "chapter.xhtml", "locations": {"progression": 2}}),
        json!({"href": "chapter.xhtml", "text": {"highlight": false}}),
        json!({"href": "chapter.xhtml", "locations": {"position": 0}}),
    ] {
        let mut value = state();
        value["position"] = locator.clone();
        assert!(!validate(&value), "{locator}");
    }
}

#[test]
fn note_and_bookmark_are_retained_and_independently_identified() {
    let locator = json!({"href": "chapter.xhtml"});
    let mut value = state();
    value["bookmarks"] = json!([{"id": "same", "locator": locator, "label": "Bookmark", "createdAt": "2026-09-24T12:00:00.123Z"}]);
    value["annotations"] = json!([{"id": "same", "locator": locator, "note": "Personal note", "quote": "Passage", "color": "yellow", "createdAt": "2026-09-24T12:00:00Z", "updatedAt": "2026-09-24T12:00:00Z"}]);
    assert!(validate(&value));
    value["annotations"][0]["updatedAt"] = json!("invalid");
    assert!(!validate(&value));
}

#[test]
fn saved_dom_range_bounds() {
    let point = json!({"cssSelector": "p", "textNodeIndex": 0, "charOffset": 3});
    let mut value = state();
    value["position"] =
        json!({"href": "chapter.xhtml", "locations": {"domRange": {"start": point, "end": point}}});
    assert!(validate(&value));
    value["position"] = json!({"href": "chapter.xhtml", "locations": {"domRange": {"start": point, "end": point}, "domRangeIndexing": "text-nodes"}});
    assert!(validate(&value));
    value["position"] = json!({"href": "chapter.xhtml", "locations": {"domRange": {"start": point, "end": point}, "domRangeIndexing": "unknown"}});
    assert!(!validate(&value));
    for invalid in [
        json!({"cssSelector": "p", "charOffset": true}),
        json!({"cssSelector": "p", "textNodeIndex": 10_000_001}),
        json!({"cssSelector": "p", "unknown": 1}),
    ] {
        value["position"] = json!({"href": "chapter.xhtml", "locations": {"domRange": {"start": invalid, "end": point}}});
        assert!(!validate(&value), "{invalid}");
    }
}

#[test]
fn payload_size_count_and_required_preferences() {
    let mut value = state();
    value["preferences"] = json!({});
    assert!(!validate(&value));
    let bookmark = json!({"id": "x", "locator": {"href": "chapter.xhtml"}, "createdAt": "2026-09-24T12:00:00Z"});
    let mut value = state();
    value["bookmarks"] = Value::Array(vec![bookmark; 2001]);
    assert!(!validate(&value));
    let mut value = state();
    value["extra"] = json!("x".repeat(MAXIMUM_BYTES));
    assert!(!validate(&value));
}

#[test]
fn locator_text_limit_matches_renderer_utf16_contract() {
    let source =
        std::fs::read_to_string(repo_file("Reader/desktop/reader/src/annotation-anchor.js"))
            .unwrap();
    assert!(source.contains(&format!("MAX_LOCATOR_TEXT={MAXIMUM_LOCATOR_TEXT}")));
    for key in ["before", "highlight", "after"] {
        let fits = "😀".repeat(MAXIMUM_LOCATOR_TEXT / 2);
        let mut value = state();
        value["position"] = json!({"href": "chapter.xhtml", "text": {key: fits}});
        assert!(validate(&value), "{key}");
        value["position"] = json!({"href": "chapter.xhtml", "text": {key: format!("{fits}x")}});
        assert!(!validate(&value), "{key}");
    }
}

#[test]
fn revision_reads_safe_integers_only() {
    let mut value = state();
    value["revision"] = json!(7);
    assert_eq!(validation::revision(&bytes(&value)).unwrap(), 7.0);
    value["revision"] = json!(-1);
    assert!(validation::revision(&bytes(&value)).is_err());
    value["revision"] = json!(1.5);
    assert!(validation::revision(&bytes(&value)).is_err());
}
