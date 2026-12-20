//! `UpdateFeedTests.swift`.
use serde_json::json;
use stillleaf_rules::{SystemVersion, UpdateAvailability, UpdateFeed};

const IDENTIFIER: &str = "com.bookspresence.app";

fn ventura() -> SystemVersion {
    SystemVersion::new(13, 0, 0)
}

#[derive(Default)]
struct Options<'a> {
    build: Option<i64>,
    version: Option<&'a str>,
    minimum: Option<&'a str>,
    url: Option<&'a str>,
    notes: Option<&'a str>,
    schema: Option<i64>,
    app: Option<&'a str>,
    sha: Option<&'a str>,
}

fn feed(options: Options<'_>) -> Vec<u8> {
    let digest = "ab".repeat(32);
    let mut latest = json!({
        "version": options.version.unwrap_or("1.6.0"),
        "build": options.build.unwrap_or(700),
        "minimumSystemVersion": options.minimum.unwrap_or("13.0"),
        "url": options.url.unwrap_or("https://stillleaf.invalid/download/Stillleaf-1.6.0.dmg"),
        "sha256": options.sha.unwrap_or(&digest),
        "size": 1234,
    });
    if let Some(notes) = options.notes {
        latest["releaseNotesURL"] = json!(notes);
    }
    serde_json::to_vec(&json!({
        "schemaVersion": options.schema.unwrap_or(1),
        "bundleIdentifier": options.app.unwrap_or(IDENTIFIER),
        "latest": latest,
    }))
    .unwrap()
}

#[test]
fn newer_build_is_offered_with_its_page() {
    let parsed = UpdateFeed::parse(
        &feed(Options {
            notes: Some("https://stillleaf.invalid/releases/1.6.0"),
            ..Options::default()
        }),
        IDENTIFIER,
    )
    .unwrap();
    let UpdateAvailability::Available(release) = parsed.availability(612, ventura()) else {
        panic!("expected an update");
    };
    assert_eq!(release.version, "1.6.0");
    assert_eq!(
        release.page_url(),
        "https://stillleaf.invalid/releases/1.6.0"
    );
}

#[test]
fn same_or_older_build_is_up_to_date() {
    let parsed = UpdateFeed::parse(
        &feed(Options {
            build: Some(612),
            ..Options::default()
        }),
        IDENTIFIER,
    )
    .unwrap();
    assert_eq!(
        parsed.availability(612, ventura()),
        UpdateAvailability::UpToDate
    );
    assert_eq!(
        parsed.availability(900, ventura()),
        UpdateAvailability::UpToDate
    );
}

#[test]
fn release_needing_newer_system_is_not_offered() {
    let parsed = UpdateFeed::parse(
        &feed(Options {
            minimum: Some("14.2"),
            ..Options::default()
        }),
        IDENTIFIER,
    )
    .unwrap();
    assert!(matches!(
        parsed.availability(612, ventura()),
        UpdateAvailability::RequiresNewerSystem(_)
    ));
    assert!(matches!(
        parsed.availability(612, SystemVersion::new(14, 2, 0)),
        UpdateAvailability::Available(_)
    ));
}

#[test]
fn rejects_unsafe_or_foreign_feeds() {
    let rejected = [
        feed(Options {
            url: Some("http://stillleaf.invalid/Stillleaf.dmg"),
            ..Options::default()
        }),
        feed(Options {
            url: Some("https://user:secret@stillleaf.invalid/Stillleaf.dmg"),
            ..Options::default()
        }),
        feed(Options {
            notes: Some("file:///Applications"),
            ..Options::default()
        }),
        feed(Options {
            schema: Some(2),
            ..Options::default()
        }),
        feed(Options {
            app: Some("com.example.other"),
            ..Options::default()
        }),
        feed(Options {
            sha: Some("not-a-digest"),
            ..Options::default()
        }),
        feed(Options {
            version: Some("1.6"),
            ..Options::default()
        }),
        feed(Options {
            build: Some(0),
            ..Options::default()
        }),
        feed(Options {
            minimum: Some("fourteen"),
            ..Options::default()
        }),
        b"{".to_vec(),
        vec![0; UpdateFeed::MAXIMUM_SIZE + 1],
    ];
    for data in rejected {
        assert!(UpdateFeed::parse(&data, IDENTIFIER).is_err());
    }
}
