//! The journal's JSON encoding: sorted keys and millisecond dates, like the Mac's
//! `JSONEncoder` with `.sortedKeys` and `.millisecondsSince1970`.
//!
//! The Mac decides whether two rows are the same by encoding both and comparing the bytes
//! (`ReadingStore.canonicalData`), and it stores a value only after a JSON round trip
//! (`canonicalized`). These helpers do the same so Rust and Swift agree on what is a conflict.

use serde::{de::DeserializeOwned, Serialize};

/// Encodes with sorted keys. `serde_json::Value` keeps object keys in a `BTreeMap`.
pub fn encode<T: Serialize>(value: &T) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&serde_json::to_value(value)?)
}

/// Encodes with sorted keys and indentation, for files people may open.
pub fn encode_pretty<T: Serialize>(value: &T) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec_pretty(&serde_json::to_value(value)?)
}

pub fn decode<T: DeserializeOwned>(data: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(data)
}

/// The value a JSON round trip produces, as the Mac stores it.
pub fn canonicalized<T: Serialize + DeserializeOwned>(value: &T) -> serde_json::Result<T> {
    decode(&encode(value)?)
}

/// Byte equality of the canonical encodings.
pub fn canonically_equal<T: Serialize>(lhs: &T, rhs: &T) -> serde_json::Result<bool> {
    Ok(encode(lhs)? == encode(rhs)?)
}
