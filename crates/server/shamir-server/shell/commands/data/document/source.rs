//! Reading one document, bounded.

use std::fs::File;
use std::io::Read;

use serde::de::DeserializeOwned;

use crate::shell::commands::manage::Refusal;

/// Largest accepted document or module file.
const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;

pub(in crate::shell) fn read_bounded(reader: &mut dyn Read) -> Result<Vec<u8>, Refusal> {
    let mut bytes = Vec::new();
    Read::take(reader, MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Refusal::document(format!("cannot read it: {error}")))?;
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(Refusal::document("it is larger than 16 MiB"));
    }
    Ok(bytes)
}

pub(in crate::shell) fn read_file(path: &str) -> Result<Vec<u8>, Refusal> {
    let mut file =
        File::open(path).map_err(|error| Refusal::document(format!("cannot open it: {error}")))?;
    read_bounded(&mut file)
}

/// The first integer literal of a JSON text that 64 bits cannot hold.
/// `serde_json` would read it as a rounded float, so the text decides.
fn oversized_integer(bytes: &[u8]) -> Option<&str> {
    let mut at = 0;
    let mut in_string = false;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' if in_string => at += 1,
            b'"' => in_string = !in_string,
            b'-' | b'0'..=b'9' if !in_string => {
                let length = bytes[at..]
                    .iter()
                    .position(|byte| !b"0123456789+-.eE".contains(byte))
                    .unwrap_or(bytes.len() - at);
                let literal = std::str::from_utf8(&bytes[at..at + length]).unwrap_or_default();
                let digits = literal.strip_prefix('-').unwrap_or(literal);
                if !digits.is_empty()
                    && digits.bytes().all(|byte| byte.is_ascii_digit())
                    && literal.parse::<u64>().is_err()
                    && literal.parse::<i64>().is_err()
                {
                    return Some(literal);
                }
                at += length;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    None
}

pub(in crate::shell) fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Refusal> {
    if let Some(literal) = oversized_integer(bytes) {
        return Err(Refusal::document(format!(
            "the integer {literal} does not fit in 64 bits; write it as a float or a string"
        )));
    }
    serde_json::from_slice(bytes).map_err(|error| Refusal::document(error.to_string()))
}
