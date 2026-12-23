//! Tests for the canonical REST session audience helpers.

use crate::server::state::rest_nonce::audience::{
    is_rest_audience, rest_audience_authority, rest_audience_for_authority, REST_AUDIENCE_PREFIX,
};

#[test]
fn accepts_canonical_lowercase_authorities() {
    for authority in ["api.example:8443", "localhost", "[::1]:443", "a-b.c-d:1"] {
        assert!(
            rest_audience_for_authority(authority).is_some(),
            "authority should be canonical: {authority}"
        );
    }
}

#[test]
fn audience_is_prefix_plus_authority() {
    assert_eq!(
        rest_audience_for_authority("api.example:8443").as_deref(),
        Some("rest:api.example:8443")
    );
    assert_eq!(REST_AUDIENCE_PREFIX, "rest:");
}

#[test]
fn authority_round_trips() {
    for authority in ["api.example:8443", "[::1]:443", "host-1"] {
        let audience = rest_audience_for_authority(authority).unwrap();
        assert_eq!(rest_audience_authority(&audience), Some(authority));
        assert!(is_rest_audience(&audience));
    }
}

#[test]
fn rejects_malformed_authorities() {
    for authority in [
        "",
        "API.example:8443",
        "host name",
        "host/path",
        "host?query",
    ] {
        assert!(
            rest_audience_for_authority(authority).is_none(),
            "authority should be rejected: {authority}"
        );
        assert!(rest_audience_authority(authority).is_none());
    }
}

#[test]
fn is_rest_audience_rejects_wrong_prefix_or_empty_authority() {
    assert!(!is_rest_audience("stream:api.example"));
    assert!(!is_rest_audience("rest:"));
    assert!(!is_rest_audience("api.example"));
}
