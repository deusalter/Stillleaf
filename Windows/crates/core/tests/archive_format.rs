use stillleaf_core::{
    codec, HistoryArchive, IntervalDisposition, ReadingInterval, SwiftDate, TrackerPhase,
};

const SAMPLE: &str = r#"{
  "books":[{"id":"epub:ab","observedAt":1764000000123.5,"sharingExcluded":false,"source":"stillleaf-epub","title":"Quiet Hours","trackingExcluded":false}],
  "corrections":[],
  "events":[{"bookID":"epub:ab","date":1764000060000,"detail":"","id":"E1","kind":"pageTurn","pageTurn":{"fromPage":1,"layoutSignature":"s","pagesRead":1,"toPage":2,"visiblePages":1},"sessionID":"S1"}],
  "exportedAt":1764000100000,
  "goals":[{"createdAt":1764000000000,"effectiveDay":"2025-11-24","id":"G1","minutes":20,"pages":20,"primaryUnit":"pages"}],
  "intervals":[{"bookID":"epub:ab","disposition":"uncertain","duration":60,"end":1764000060000,"id":"I1","mode":"automatic","sessionID":"S1","start":1764000000000,"timezoneID":"Europe/London"}],
  "merges":[],
  "progress":[{"bookID":"epub:ab","id":"P1","observedAt":1764000060000,"reliable":true,"source":"stillleaf-epub-location","fraction":null}],
  "version":1
}"#;

#[test]
fn decodes_a_mac_archive_including_legacy_values() {
    let archive: HistoryArchive = codec::decode(SAMPLE.as_bytes()).unwrap();
    assert_eq!(
        archive.intervals[0].disposition,
        IntervalDisposition::Credited
    );
    assert_eq!(archive.books[0].observed_at.json_millis(), 1764000000123.5);
    assert_eq!(archive.progress[0].fraction, None);
    assert_eq!(archive.events[0].page_turn.as_ref().unwrap().to_page, 2);
}

#[test]
fn encodes_sorted_keys_and_omits_missing_optionals() {
    let archive: HistoryArchive = codec::decode(SAMPLE.as_bytes()).unwrap();
    let text = String::from_utf8(codec::encode(&archive).unwrap()).unwrap();
    assert!(
        text.starts_with(
            r#"{"books":[{"id":"epub:ab","observedAt":1764000000123.5,"sharingExcluded":false"#
        ),
        "{text}"
    );
    assert!(!text.contains("null"), "{text}");
    assert!(text.contains(r#""disposition":"credited""#));
    assert!(
        text.contains(r#""fromPage":1,"#),
        "integers stay integers: {text}"
    );
    let again: HistoryArchive = codec::decode(text.as_bytes()).unwrap();
    assert_eq!(again, archive);
}

#[test]
fn every_array_is_required_like_swift() {
    let missing = SAMPLE.replace(r#""merges":[],"#, "");
    assert!(codec::decode::<HistoryArchive>(missing.as_bytes()).is_err());
}

#[test]
fn unknown_enum_values_fail_closed() {
    let bad = SAMPLE.replace(r#""mode":"automatic""#, r#""mode":"guessed""#);
    assert!(codec::decode::<HistoryArchive>(bad.as_bytes()).is_err());
    assert_eq!(
        codec::decode::<TrackerPhase>(br#""uncertain""#).unwrap(),
        TrackerPhase::Reading
    );
}

#[test]
fn canonicalized_interval_is_stable() {
    let interval = ReadingInterval {
        id: "I".into(),
        session_id: "S".into(),
        book_id: "B".into(),
        start: SwiftDate::from_reference(786_000_000.000_123_4),
        end: SwiftDate::from_reference(786_000_060.987_654_3),
        duration: 60.9,
        timezone_id: "UTC".into(),
        mode: stillleaf_core::ReadingMode::Manual,
        disposition: IntervalDisposition::Credited,
        audio_session_id: None,
    };
    let once = codec::canonicalized(&interval).unwrap();
    let twice = codec::canonicalized(&once).unwrap();
    assert!(codec::canonically_equal(&once, &twice).unwrap());
    assert_eq!(once.start, interval.start.canonical());
}
