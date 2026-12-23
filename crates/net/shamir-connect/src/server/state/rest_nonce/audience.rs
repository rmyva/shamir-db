//! Canonical REST session audience (`rest:<authority>`).

/// Prefix of every REST session audience.
pub const REST_AUDIENCE_PREFIX: &str = "rest:";

/// Whether `authority` is a canonical lowercase authority.
///
/// Canonical authorities are non-empty and contain only ASCII lowercase
/// letters, ASCII digits, or one of `: . - [ ]`.
fn is_canonical_authority(authority: &str) -> bool {
    !authority.is_empty()
        && authority.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b':' | b'.' | b'-' | b'[' | b']')
        })
}

/// REST audience bound to `authority`, or `None` when the authority is not
/// canonical (e.g. contains uppercase).
pub fn rest_audience_for_authority(authority: &str) -> Option<String> {
    if is_canonical_authority(authority) {
        Some(format!("{REST_AUDIENCE_PREFIX}{authority}"))
    } else {
        None
    }
}

/// Authority of a REST audience, or `None` when the prefix or the authority
/// is malformed.
pub fn rest_audience_authority(audience: &str) -> Option<&str> {
    let suffix = audience.strip_prefix(REST_AUDIENCE_PREFIX)?;
    if is_canonical_authority(suffix) {
        Some(suffix)
    } else {
        None
    }
}

/// Whether `audience` is a well-formed REST session audience.
pub fn is_rest_audience(audience: &str) -> bool {
    rest_audience_authority(audience).is_some()
}
