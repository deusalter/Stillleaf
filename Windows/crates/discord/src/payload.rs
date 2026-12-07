//! The JSON Stillleaf sends (`DiscordActivityPayload`): the version-1 handshake, `SET_ACTIVITY` with
//! the supported `Playing` type (`0`), and the clear that sets the activity to `null`.

use serde_json::{json, Map, Value};
use stillleaf_core::{BookRecord, ProgressObservation};

/// Discord's limit for `details` and `state`.
const MAXIMUM_TEXT: usize = 128;

/// What one card shows. `pages_turned` selects page mode, which never carries a running timestamp.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityContent {
    pub book: BookRecord,
    pub progress: Option<ProgressObservation>,
    /// Credited seconds in this session, for the elapsed display outside page mode.
    pub elapsed: f64,
    pub paused: bool,
    pub current_page: Option<i64>,
    pub current_total_pages: Option<i64>,
    pub pages_turned: Option<i64>,
}

impl ActivityContent {
    pub fn new(book: BookRecord) -> Self {
        ActivityContent {
            book,
            progress: None,
            elapsed: 0.0,
            paused: false,
            current_page: None,
            current_total_pages: None,
            pages_turned: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayloadError {
    MissingApplicationId,
}

/// A prepared `SET_ACTIVITY` request and the nonce its acknowledgement will carry.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub payload: Vec<u8>,
    pub nonce: String,
}

pub fn handshake(application_id: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({ "v": 1, "client_id": application_id })).unwrap()
}

pub fn activity(
    content: &ActivityContent,
    application_id: &str,
    asset_key: &str,
    pid: u32,
    now_unix: f64,
) -> Result<Prepared, PayloadError> {
    if application_id.trim().is_empty() {
        return Err(PayloadError::MissingApplicationId);
    }
    let book = &content.book;
    let pages_mode = content.pages_turned.is_some();
    let raw_state = match content.pages_turned {
        Some(turned) => page_activity_state(
            book,
            content.current_page,
            content.current_total_pages,
            turned,
            content.paused,
        ),
        None => joined([
            trimmed_author(book),
            if content.paused {
                Some("Paused".to_owned())
            } else {
                reliable_progress_text(content.progress.as_ref())
            },
        ]),
    };
    let state = limited(&raw_state);
    let mut activity = Map::new();
    activity.insert("type".into(), json!(0));
    let details = if pages_mode {
        book.title.clone()
    } else {
        format!("Reading {}", book.title)
    };
    activity.insert("details".into(), json!(limited(&details)));
    activity.insert("instance".into(), json!(false));
    if !content.paused && !pages_mode {
        let start = (now_unix - content.elapsed.max(0.0)) as i64;
        activity.insert("timestamps".into(), json!({ "start": start }));
    }
    if !state.is_empty() {
        activity.insert("state".into(), json!(state));
    }
    if let Some(key) = uploaded_asset_key(asset_key) {
        activity.insert("assets".into(), json!({ "large_image": key }));
    }
    let nonce = new_nonce();
    let payload = serde_json::to_vec(&json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": pid, "activity": Value::Object(activity) },
        "nonce": nonce,
    }))
    .unwrap();
    Ok(Prepared { payload, nonce })
}

pub fn clear(pid: u32) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": pid, "activity": Value::Null },
        "nonce": new_nonce(),
    }))
    .unwrap()
}

/// Foundation's `UUID().uuidString`: uppercase and hyphenated.
fn new_nonce() -> String {
    uuid::Uuid::new_v4().hyphenated().to_string().to_uppercase()
}

/// `PublicBookCover.uploadedAssetKey`: a registered asset name, never a path or URL. Windows has no
/// public cover lookup, so this generic asset is the only artwork.
pub fn uploaded_asset_key(candidate: &str) -> Option<&str> {
    let key = candidate.trim();
    (!key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-'))
    .then_some(key)
}

fn trimmed_author(book: &BookRecord) -> Option<String> {
    book.author.as_deref().map(|a| a.trim().to_owned())
}

fn joined<const N: usize>(parts: [Option<String>; N]) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" • ")
}

fn reliable_progress_text(progress: Option<&ProgressObservation>) -> Option<String> {
    let progress = progress.filter(|p| p.reliable)?;
    if let (Some(page), Some(total)) = (progress.page, progress.total_pages) {
        if total > 0 {
            return Some(format!("Page {page} of {total}"));
        }
    }
    if let Some(fraction) = progress.fraction.filter(|f| f.is_finite()) {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0).round() as i64;
        return Some(format!("{percent}% complete"));
    }
    let location = progress.location.as_deref()?.trim();
    (!location.is_empty()).then(|| format!("Location {location}"))
}

fn page_activity_state(
    book: &BookRecord,
    current_page: Option<i64>,
    total_pages: Option<i64>,
    pages_turned: i64,
    paused: bool,
) -> String {
    joined([
        trimmed_author(book),
        layout_page_text(current_page, total_pages),
        Some(format!("{} pages this session", pages_turned.max(0))),
        paused.then(|| "Paused".to_owned()),
    ])
}

fn layout_page_text(current_page: Option<i64>, total_pages: Option<i64>) -> Option<String> {
    let page = current_page.filter(|p| *p > 0)?;
    match total_pages {
        Some(total) if total > 0 && page <= total => Some(format!("Page {page} of {total}")),
        _ => Some(format!("Page {page}")),
    }
}

/// Discord counts characters; this keeps whole Unicode scalars.
fn limited(value: &str) -> String {
    value.chars().take(MAXIMUM_TEXT).collect()
}

/// The `nonce` of a request or response, if it has one.
pub fn nonce_of(object: &Value) -> Option<&str> {
    object.get("nonce").and_then(Value::as_str)
}

/// `discordDiagnosticMessage`: Discord's own message without control or format characters, trimmed
/// and bounded, so it is safe to show.
pub fn diagnostic_message(object: &Value) -> Option<String> {
    let raw = object
        .get("data")
        .and_then(|d| d.get("message"))
        .and_then(Value::as_str)
        .or_else(|| object.get("message").and_then(Value::as_str))?;
    let safe: String = raw.chars().filter(|c| !is_control_or_format(*c)).collect();
    let safe = safe.trim();
    (!safe.is_empty()).then(|| safe.chars().take(160).collect())
}

/// Foundation's `controlCharacters`: categories Cc and Cf.
fn is_control_or_format(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}'
            | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use stillleaf_core::SwiftDate;

    fn book(title: &str, author: Option<&str>) -> BookRecord {
        let mut book = BookRecord::new("book-1", title, "stillleaf-epub", SwiftDate::now());
        book.author = author.map(str::to_owned);
        book
    }

    fn progress(reliable: bool) -> ProgressObservation {
        ProgressObservation {
            id: "p".into(),
            book_id: "book-1".into(),
            observed_at: SwiftDate::now(),
            page: Some(12),
            total_pages: Some(286),
            fraction: None,
            location: None,
            source: "accessibility".into(),
            reliable,
            session_id: None,
            audio: None,
        }
    }

    fn object(prepared: &Prepared) -> Value {
        serde_json::from_slice(&prepared.payload).unwrap()
    }

    fn activity_of(prepared: &Prepared) -> Value {
        object(prepared)["args"]["activity"].clone()
    }

    const NOW: f64 = 1_800_000_000.0;

    #[test]
    fn activity_uses_supported_playing_type_and_credited_elapsed() {
        let mut content =
            ActivityContent::new(book("The Left Hand of Darkness", Some("Ursula K. Le Guin")));
        content.progress = Some(progress(true));
        content.elapsed = 125.0;
        let prepared = activity(&content, "123456", "books", 4242, NOW).unwrap();
        let object = object(&prepared);
        let activity = &object["args"]["activity"];

        assert_eq!(object["cmd"], "SET_ACTIVITY");
        assert_eq!(object["args"]["pid"], 4242);
        assert_eq!(object["nonce"], prepared.nonce.as_str());
        assert_eq!(prepared.nonce, prepared.nonce.to_uppercase());
        assert_eq!(activity["type"], 0);
        assert_eq!(activity["details"], "Reading The Left Hand of Darkness");
        assert_eq!(activity["state"], "Ursula K. Le Guin • Page 12 of 286");
        assert_eq!(activity["instance"], false);
        assert!(activity.get("party").is_none());
        assert_eq!(activity["assets"]["large_image"], "books");
        assert_eq!(activity["timestamps"]["start"], (NOW - 125.0) as i64);
    }

    #[test]
    fn activity_omits_unreliable_progress_and_empty_artwork() {
        let mut content = ActivityContent::new(book("A Book", None));
        content.progress = Some(progress(false));
        content.elapsed = 10.0;
        let activity = activity_of(&activity(&content, "123456", "", 1, NOW).unwrap());

        assert!(activity.get("assets").is_none());
        assert!(activity.get("state").is_none());
        assert_eq!(activity["details"], "Reading A Book");
    }

    #[test]
    fn paused_activity_keeps_attribution_without_running_time() {
        let mut content = ActivityContent::new(book("A Book", Some("An Author")));
        content.progress = Some(progress(true));
        content.elapsed = 125.0;
        content.paused = true;
        let activity = activity_of(&activity(&content, "123456", "books", 1, NOW).unwrap());

        assert_eq!(activity["details"], "Reading A Book");
        assert_eq!(activity["state"], "An Author • Paused");
        assert!(activity.get("timestamps").is_none());
        assert_eq!(activity["assets"]["large_image"], "books");
    }

    #[test]
    fn page_activity_uses_layout_total_and_keeps_zero_pages_without_timestamp() {
        let mut content = ActivityContent::new(book("A Book", Some("An Author")));
        content.elapsed = 125.0;
        content.current_page = Some(12);
        content.current_total_pages = Some(286);
        content.pages_turned = Some(0);
        let activity = activity_of(&activity(&content, "123456", "books", 1, NOW).unwrap());

        assert_eq!(activity["details"], "A Book");
        assert_eq!(
            activity["state"],
            "An Author • Page 12 of 286 • 0 pages this session"
        );
        assert!(activity.get("timestamps").is_none());
    }

    #[test]
    fn paused_page_activity_includes_paused_without_timestamp() {
        let mut content = ActivityContent::new(book("A Book", Some("An Author")));
        content.elapsed = 125.0;
        content.paused = true;
        content.current_page = Some(12);
        content.current_total_pages = Some(286);
        content.pages_turned = Some(7);
        let activity = activity_of(&activity(&content, "123456", "books", 1, NOW).unwrap());

        assert_eq!(activity["details"], "A Book");
        assert_eq!(
            activity["state"],
            "An Author • Page 12 of 286 • 7 pages this session • Paused"
        );
        assert!(activity.get("timestamps").is_none());
    }

    #[test]
    fn page_activity_falls_back_when_layout_total_is_invalid() {
        let state = |page: i64, total: i64| {
            let mut content = ActivityContent::new(book("A Book", Some("An Author")));
            content.current_page = Some(page);
            content.current_total_pages = Some(total);
            content.pages_turned = Some(3);
            activity_of(&activity(&content, "123456", "", 1, NOW).unwrap())["state"].clone()
        };
        assert_eq!(state(12, 0), "An Author • Page 12 • 3 pages this session");
        assert_eq!(state(12, 11), "An Author • Page 12 • 3 pages this session");
        assert_eq!(state(0, 286), "An Author • 3 pages this session");
    }

    #[test]
    fn native_reader_page_mode_without_a_layout_position() {
        // What the built-in reader sends: no layout page, a negative count shown as zero.
        let mut content = ActivityContent::new(book("A Book", Some("  An Author ")));
        content.pages_turned = Some(-2);
        let activity = activity_of(&activity(&content, "1", "", 1, NOW).unwrap());
        assert_eq!(activity["state"], "An Author • 0 pages this session");
    }

    #[test]
    fn missing_application_id_is_refused() {
        let content = ActivityContent::new(book("A Book", None));
        assert_eq!(
            activity(&content, "  ", "", 1, NOW).unwrap_err(),
            PayloadError::MissingApplicationId
        );
    }

    #[test]
    fn long_text_is_limited_and_progress_falls_back_to_fraction_then_location() {
        let mut content = ActivityContent::new(book(&"é".repeat(200), None));
        let mut p = progress(true);
        p.total_pages = None;
        p.fraction = Some(0.426);
        content.progress = Some(p.clone());
        let a = activity_of(&activity(&content, "1", "", 1, NOW).unwrap());
        assert_eq!(a["details"].as_str().unwrap().chars().count(), 128);
        assert_eq!(a["state"], "43% complete");
        p.fraction = None;
        p.location = Some(" 1234 ".into());
        content.progress = Some(p);
        let a = activity_of(&activity(&content, "1", "", 1, NOW).unwrap());
        assert_eq!(a["state"], "Location 1234");
    }

    #[test]
    fn asset_keys_must_be_registered_names() {
        assert_eq!(uploaded_asset_key(" books_1-a "), Some("books_1-a"));
        assert_eq!(uploaded_asset_key(""), None);
        assert_eq!(uploaded_asset_key("https://x.example/a.png"), None);
        assert_eq!(uploaded_asset_key("C:\\cover.jpg"), None);
    }

    #[test]
    fn clear_sets_activity_to_null_and_handshake_names_the_application() {
        let object: Value = serde_json::from_slice(&clear(7)).unwrap();
        assert_eq!(object["cmd"], "SET_ACTIVITY");
        assert!(object["args"]["activity"].is_null());
        assert_eq!(object["args"]["pid"], 7);
        let hello: Value = serde_json::from_slice(&handshake("123")).unwrap();
        assert_eq!(hello, json!({ "v": 1, "client_id": "123" }));
    }

    #[test]
    fn diagnostics_drop_control_characters_and_stay_bounded() {
        let error = json!({ "evt": "ERROR", "data": { "message": "Invalid\tactivity\n" } });
        assert_eq!(
            diagnostic_message(&error).as_deref(),
            Some("Invalidactivity")
        );
        let close = json!({ "message": format!("{}\u{200B}", "x".repeat(300)) });
        assert_eq!(diagnostic_message(&close).unwrap().len(), 160);
        assert_eq!(diagnostic_message(&json!({ "message": " \n " })), None);
    }
}
