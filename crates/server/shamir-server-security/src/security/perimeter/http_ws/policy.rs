//! Canonical authority parsing for browser WebSocket listener configuration.

use std::net::Ipv6Addr;

/// Returns the canonical authority for a browser WebSocket listener entry.
/// Entries must already be canonical: host names are lowercase, IPv6 literals
/// are bracketed, and the scheme-default port is omitted.
pub fn canonical_authority(value: &str, tls: bool) -> Option<String> {
    if value.is_empty()
        || value
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        || value.contains(['@', '/', '?', '#', '%'])
    {
        return None;
    }
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let (literal, suffix) = rest.split_once(']')?;
        let address = literal.parse::<Ipv6Addr>().ok()?;
        (format!("[{address}]"), parse_port(suffix)?)
    } else {
        let (host, suffix) = match value.find(':') {
            Some(at) => value.split_at(at),
            None => (value, ""),
        };
        let host = host.to_ascii_lowercase();
        let label_ok = |label: &str| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        if host.len() > 253 || !host.split('.').all(label_ok) {
            return None;
        }
        (host, parse_port(suffix)?)
    };
    let default = if tls { 443 } else { 80 };
    Some(match port.filter(|port| *port != default) {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

/// `""` -> no port; `":N"` with 1 <= N <= 65535 -> `Some(N)`; anything else invalid.
fn parse_port(suffix: &str) -> Option<Option<u16>> {
    if suffix.is_empty() {
        return Some(None);
    }
    let digits = suffix.strip_prefix(':')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .map(Some)
}
