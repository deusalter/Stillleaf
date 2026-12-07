//! CSV export formatting exactly as `ReadingStore.exportCSV` writes it.

use crate::date::SwiftDate;
use crate::models::AuditEvent;

/// `ISO8601DateFormatter().string(from:)`: UTC, whole seconds (truncated toward the past), `Z`.
pub fn iso8601(date: SwiftDate) -> String {
    let seconds = date.unix().floor();
    if !seconds.is_finite() {
        return String::new();
    }
    match jiff::Timestamp::from_second(seconds as i64) {
        Ok(timestamp) => timestamp.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
        Err(_) => String::new(),
    }
}

/// Swift's `Double.description`: shortest round-trip digits, decimal notation unless the decimal
/// exponent is below -3 or the magnitude exceeds 2^54, then `1e-05` / `1.5e+20` style.
pub fn swift_double(value: f64) -> String {
    if value.is_nan() {
        return "nan".into();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-inf" } else { "inf" }.into();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value == 0.0 {
        return format!("{sign}0.0");
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if exponent + 1 < -3 || value.abs() > 18_014_398_509_481_984.0 {
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{mantissa}e{exponent_sign}{:02}",
            exponent.unsigned_abs()
        );
    }
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if exponent >= 0 {
        let whole = exponent as usize + 1;
        if digits.len() <= whole {
            format!("{sign}{digits}{}.0", "0".repeat(whole - digits.len()))
        } else {
            format!("{sign}{}.{}", &digits[..whole], &digits[whole..])
        }
    } else {
        format!("{sign}0.{}{digits}", "0".repeat((-exponent - 1) as usize))
    }
}

pub fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// Header and rows joined by `\n`, with a final newline.
pub fn csv_text(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut lines = vec![header
        .iter()
        .map(|h| csv_field(h))
        .collect::<Vec<_>>()
        .join(",")];
    lines.extend(rows.iter().map(|row| {
        row.iter()
            .map(|f| csv_field(f))
            .collect::<Vec<_>>()
            .join(",")
    }));
    lines.join("\n") + "\n"
}

pub const INTERVAL_HEADER: [&str; 10] = [
    "id",
    "session_id",
    "book_id",
    "start",
    "end",
    "duration_seconds",
    "timezone",
    "mode",
    "disposition",
    "audio_session_id",
];
pub const BOOK_HEADER: [&str; 11] = [
    "id",
    "title",
    "author",
    "source",
    "observed_at",
    "cover_path",
    "cover_source",
    "tracking_excluded",
    "sharing_excluded",
    "format",
    "audio_file_name",
];
pub const GOAL_HEADER: [&str; 6] = [
    "id",
    "effective_day",
    "minutes",
    "pages",
    "primary_unit",
    "created_at",
];
pub const CORRECTION_HEADER: [&str; 5] = [
    "id",
    "created_at",
    "original_interval_ids",
    "replacement_interval_ids",
    "reason",
];
pub const EVENT_HEADER: [&str; 25] = [
    "id",
    "date",
    "kind",
    "book_id",
    "session_id",
    "detail",
    "from_page",
    "to_page",
    "pages_read",
    "visible_pages",
    "layout_signature",
    "finished_at",
    "completion_source",
    "completion_imported",
    "rating_state",
    "rating_value",
    "adjustment_pages",
    "adjustment_recorded_at",
    "adjustment_reason",
    "annual_goal_year",
    "annual_goal_state",
    "annual_goal_books",
    "review_state",
    "review_text",
    "started_at",
];
pub const PROGRESS_HEADER: [&str; 12] = [
    "id",
    "book_id",
    "observed_at",
    "page",
    "total_pages",
    "fraction",
    "location",
    "source",
    "reliable",
    "content_position_seconds",
    "content_duration_seconds",
    "session_id",
];

pub fn event_row(event: &AuditEvent) -> Vec<String> {
    let mut row = vec![
        event.id.clone(),
        iso8601(event.date),
        event.kind.clone(),
        event.book_id.clone().unwrap_or_default(),
        event.session_id.clone().unwrap_or_default(),
        event.detail.clone(),
    ];
    let blank = |count: usize| vec![String::new(); count];
    row.extend(match &event.page_turn {
        Some(page) => vec![
            page.from_page.to_string(),
            page.to_page.to_string(),
            page.pages_read.to_string(),
            page.visible_pages.to_string(),
            page.layout_signature.clone(),
        ],
        None => blank(5),
    });
    row.extend(match &event.completion {
        Some(completion) => vec![
            completion.finished_at.map(iso8601).unwrap_or_default(),
            completion.source.clone(),
            completion.imported.to_string(),
        ],
        None => blank(3),
    });
    row.extend(match &event.rating {
        Some(rating) => vec![
            if rating.value.is_none() {
                "clear"
            } else {
                "set"
            }
            .to_owned(),
            rating.value.map(swift_double).unwrap_or_default(),
        ],
        None => blank(2),
    });
    row.extend(match &event.page_adjustment {
        Some(adjustment) => vec![
            adjustment.pages.to_string(),
            iso8601(adjustment.recorded_at),
            adjustment.reason.clone(),
        ],
        None => blank(3),
    });
    row.extend(match &event.annual_goal {
        Some(goal) => vec![
            goal.year.to_string(),
            if goal.books.is_none() {
                "disabled"
            } else {
                "set"
            }
            .to_owned(),
            goal.books.map(|b| b.to_string()).unwrap_or_default(),
        ],
        None => blank(3),
    });
    row.extend(match &event.review {
        Some(review) => vec![
            if review.text.is_none() {
                "clear"
            } else {
                "set"
            }
            .to_owned(),
            review.text.clone().unwrap_or_default(),
        ],
        None => blank(2),
    });
    row.push(
        event
            .completion
            .as_ref()
            .and_then(|c| c.started_at)
            .map(iso8601)
            .unwrap_or_default(),
    );
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_print_like_swift() {
        assert_eq!(swift_double(60.0), "60.0");
        assert_eq!(swift_double(0.5), "0.5");
        assert_eq!(swift_double(1.0000003), "1.0000003");
        assert_eq!(swift_double(0.0004), "0.0004");
        assert_eq!(swift_double(0.0001), "0.0001");
        assert_eq!(swift_double(0.00001), "1e-05");
        assert_eq!(swift_double(-2.5), "-2.5");
        assert_eq!(swift_double(1e16), "10000000000000000.0");
        assert_eq!(swift_double(1e20), "1e+20");
        assert_eq!(swift_double(31_622_400.0), "31622400.0");
    }

    #[test]
    fn iso8601_truncates_to_whole_seconds() {
        assert_eq!(
            iso8601(SwiftDate::from_unix(1_700_000_000.9)),
            "2023-11-14T22:13:20Z"
        );
        assert_eq!(iso8601(SwiftDate::from_unix(-0.5)), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn fields_are_quoted_only_when_needed() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("Comma, \"Quote\""), "\"Comma, \"\"Quote\"\"\"");
        assert_eq!(csv_field("line\nbreak"), "\"line\nbreak\"");
    }
}
