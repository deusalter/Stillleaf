//! Reader dates as `ISO8601DateFormatter` writes and reads them.
//!
//! Reader state and reader records date things as text, unlike the journal: `2026-09-24T12:00:00Z`
//! or, with `.withFractionalSeconds`, `2026-09-24T12:00:00.123Z`. The Mac reads either form and
//! writes the second. Foundation converts through ICU, whose dates are whole milliseconds since
//! 1970 in a double, so the arithmetic here is the same: `ms / 1000 - 978307200` when reading, and
//! the nearest millisecond (`(t + 978307200) * 1000 + 0.5`, floored) when writing.

use stillleaf_core::SwiftDate;

/// Parses `yyyy-MM-dd'T'HH:mm:ss[.SSS…](Z|±HH:mm)`. A fraction is cut to milliseconds, as ICU does.
pub fn parse(text: &str) -> Option<SwiftDate> {
    let b = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = b.get(range)?;
        if part.is_empty() || !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(part.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    };
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (hour, minute, second) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut cursor = 19;
    let mut millis = 0;
    if b[cursor] == b'.' {
        let start = cursor + 1;
        let mut end = start;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
        }
        if end == start || end - start > 9 {
            return None;
        }
        for (index, d) in b[start..end.min(start + 3)].iter().enumerate() {
            millis += i64::from(d - b'0') * [100, 10, 1][index];
        }
        cursor = end;
    }
    let offset = match b.get(cursor)? {
        b'Z' if cursor + 1 == b.len() => 0,
        sign @ (b'+' | b'-') => {
            let rest = &text[cursor + 1..];
            let (h, m) = match rest.len() {
                5 if rest.as_bytes()[2] == b':' => (&rest[0..2], &rest[3..5]),
                4 => (&rest[0..2], &rest[2..4]),
                2 => (&rest[0..2], "00"),
                _ => return None,
            };
            let parse = |s: &str| -> Option<i64> {
                s.bytes()
                    .all(|d| d.is_ascii_digit())
                    .then(|| s.parse().ok())
                    .flatten()
            };
            let (h, m) = (parse(h)?, parse(m)?);
            if h > 23 || m > 59 {
                return None;
            }
            let seconds = h * 3600 + m * 60;
            if *sign == b'-' {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    let seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    let ms = (seconds * 1000 + millis) as f64;
    Some(SwiftDate::from_json_millis(ms))
}

/// Writes a date with milliseconds in UTC, as `ISO8601DateFormatter` with `.withFractionalSeconds`.
pub fn format(date: SwiftDate) -> String {
    let ms = ((date.reference() + stillleaf_core::date::REFERENCE_OFFSET) * 1000.0 + 0.5).floor();
    let ms = if ms.is_finite() { ms as i64 } else { 0 };
    let (seconds, millis) = (ms.div_euclid(1000), ms.rem_euclid(1000));
    let (days, time) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        time / 3600,
        time % 3600 / 60,
        time % 60
    )
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_forms_and_offsets() {
        let plain = parse("2026-09-24T12:00:00Z").unwrap();
        assert_eq!(plain.unix(), 1_790_251_200.0);
        assert_eq!(
            parse("2026-09-24T12:00:00.123Z").unwrap().json_millis(),
            1_790_251_200_123.0
        );
        assert_eq!(parse("2026-09-24T14:00:00+02:00").unwrap(), plain);
        assert_eq!(
            parse("2026-09-24T12:00:00.1239Z").unwrap().json_millis(),
            1_790_251_200_123.0
        );
        for bad in [
            "2026-09-24",
            "2026-02-30T12:00:00Z",
            "2026-09-24T24:00:00Z",
            "2026-09-24 12:00:00Z",
            "2026-09-24T12:00:00",
            "2026-09-24T12:00:00.Z",
            "2026-09-24T12:00:00Zx",
            "invalid",
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn writes_milliseconds_in_utc_and_round_trips() {
        let date = SwiftDate::from_unix(1_790_000_000.0);
        assert_eq!(format(date), "2026-09-21T14:13:20.000Z");
        assert_eq!(parse(&format(date)), Some(date));
        assert_eq!(
            format(SwiftDate::from_unix(1_790_000_000.123_4)),
            "2026-09-21T14:13:20.123Z"
        );
        assert_eq!(
            format(SwiftDate::from_unix(-1.5)),
            "1969-12-31T23:59:58.500Z"
        );
    }
}
