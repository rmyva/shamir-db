//! Independently meaningful producer control for `RecordId::from_str`:
//! `RecordId::system` (deterministic, public constructor) -> `to_string`
//! -> one `from_str` parse -> identical re-encoding. Watchdog-wrapped,
//! exactly one parser entry in the case body; no private field access.

use crate::types::record_id::RecordId;
use std::str::FromStr;

use super::support::{input_hex, run_case};

#[test]
fn from_str_producer_control_system_roundtrip() {
    let text = RecordId::system("shamir").to_string();
    let diag = input_hex(text.as_bytes());
    run_case("producer_control_system_roundtrip", diag, move || {
        let reparsed = RecordId::from_str(&text)
            .map_err(|e| format!("from_str refused producer id '{text}': {e:?}"))?;
        let reencoded = reparsed.to_string();
        if reencoded != text {
            return Err(format!(
                "re-encoding mismatch: expected '{text}', got '{reencoded}'"
            ));
        }
        Ok(())
    });
}
