//! Dates exactly as Foundation keeps them.
//!
//! The Mac stores a `Date` as seconds since 2001-01-01 in a double and writes it to JSON as
//! milliseconds since 1970 (`JSONEncoder.DateEncodingStrategy.millisecondsSince1970`). It then
//! compares rows by re-encoding them, so a date that differs in its last bit makes a whole import
//! fail as a conflict. `SwiftDate` therefore holds the same double and converts with the same
//! arithmetic as swift-foundation:
//!
//! - encode: `1000.0 * (reference + 978307200.0)`
//! - decode: `Date(timeIntervalSince1970: ms / 1000.0)`, i.e. `ms / 1000.0 - 978307200.0`
//!
//! Never round a `SwiftDate` to whole milliseconds or convert it through another time type.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds between 1970-01-01 and 2001-01-01 (`Date.timeIntervalBetween1970AndReferenceDate`).
pub const REFERENCE_OFFSET: f64 = 978_307_200.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct SwiftDate(f64);

impl SwiftDate {
    /// `Date(timeIntervalSinceReferenceDate:)`.
    pub const fn from_reference(seconds: f64) -> Self {
        SwiftDate(seconds)
    }

    /// `Date(timeIntervalSince1970:)`.
    pub fn from_unix(seconds: f64) -> Self {
        SwiftDate(seconds - REFERENCE_OFFSET)
    }

    /// The value `JSONDecoder` produces for a millisecondsSince1970 number.
    pub fn from_json_millis(ms: f64) -> Self {
        Self::from_unix(ms / 1000.0)
    }

    pub fn now() -> Self {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self::from_unix(since.as_secs_f64())
    }

    /// `Date.distantFuture`: 63113904000 seconds after the reference date.
    pub const fn distant_future() -> Self {
        SwiftDate(63_113_904_000.0)
    }

    /// `Date.distantPast`.
    pub const fn distant_past() -> Self {
        SwiftDate(-63_114_076_800.0)
    }

    /// `timeIntervalSinceReferenceDate`.
    pub const fn reference(self) -> f64 {
        self.0
    }

    /// `timeIntervalSince1970`.
    pub fn unix(self) -> f64 {
        self.0 + REFERENCE_OFFSET
    }

    /// The number `JSONEncoder` writes for millisecondsSince1970.
    pub fn json_millis(self) -> f64 {
        1000.0 * self.unix()
    }

    /// `timeIntervalSince(_:)`.
    pub fn since(self, other: SwiftDate) -> f64 {
        self.0 - other.0
    }

    /// `addingTimeInterval(_:)`.
    pub fn adding(self, seconds: f64) -> Self {
        SwiftDate(self.0 + seconds)
    }

    /// What a JSON round trip turns this date into, as the Mac's `canonicalized` does.
    pub fn canonical(self) -> Self {
        Self::from_json_millis(self.json_millis())
    }

    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }
}

impl Serialize for SwiftDate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.json_millis())
    }
}

impl<'de> Deserialize<'de> for SwiftDate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let ms = f64::deserialize(deserializer)?;
        if !ms.is_finite() {
            return Err(serde::de::Error::custom("date is not a finite number"));
        }
        Ok(Self::from_json_millis(ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip_matches_foundation_arithmetic() {
        // 2026-11-02T17:00:00.123Z with a fractional millisecond, as an in-memory Date would carry.
        let date = SwiftDate::from_reference(783_795_600.123_456_7);
        let text = serde_json::to_string(&date).unwrap();
        let decoded: SwiftDate = serde_json::from_str(&text).unwrap();
        assert_eq!(decoded, date.canonical());
        // A canonical date survives any number of further round trips unchanged.
        let again: SwiftDate =
            serde_json::from_str(&serde_json::to_string(&decoded).unwrap()).unwrap();
        assert_eq!(again.reference().to_bits(), decoded.reference().to_bits());
    }

    #[test]
    fn integral_millis_decode_like_swift() {
        let decoded: SwiftDate = serde_json::from_str("1700000000000").unwrap();
        assert_eq!(
            decoded.reference(),
            1_700_000_000_000.0 / 1000.0 - REFERENCE_OFFSET
        );
        assert_eq!(decoded.json_millis(), 1_700_000_000_000.0);
    }

    #[test]
    fn distant_future_is_foundations() {
        // Foundation: Date.distantFuture.timeIntervalSince1970 == 64092211200.
        assert_eq!(SwiftDate::distant_future().unix(), 64_092_211_200.0);
    }
}
