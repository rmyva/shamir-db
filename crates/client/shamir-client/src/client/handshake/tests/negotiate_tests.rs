use crate::client::handshake::negotiate_query_version;
use crate::client::handshake::wire::{CLIENT_MAX_QUERY_VERSION, CLIENT_MIN_QUERY_VERSION};
use crate::error::ClientError;

fn err(server_min: Option<u8>, server_max: Option<u8>) -> ClientError {
    negotiate_query_version(server_min, server_max).unwrap_err()
}

/// Generic overlap: any server range containing the client's supported
/// version selects it; the helper clamps both sides, so a client that
/// later widens its range keeps picking the highest common version.
#[test]
fn highest_common_version_of_generic_overlap() {
    // Exact single-version overlap.
    assert_eq!(negotiate_query_version(Some(5), Some(5)).unwrap(), 5);
    // Server straddles the client range: clamped to the client max.
    assert_eq!(negotiate_query_version(Some(2), Some(7)).unwrap(), 5);
    // Server floor at the client floor, higher ceiling.
    assert_eq!(negotiate_query_version(Some(5), Some(9)).unwrap(), 5);
    // Server ceiling at the client max, lower floor.
    assert_eq!(negotiate_query_version(Some(2), Some(5)).unwrap(), 5);
}

#[test]
fn disjoint_ranges_are_typed_errors_with_both_sides() {
    assert!(matches!(
        err(Some(2), Some(4)),
        ClientError::QueryVersionIncompatible {
            client_min: 5,
            client_max: 5,
            server_min: Some(2),
            server_max: Some(4),
        }
    ));
}

#[test]
fn unannounced_range_is_a_typed_error() {
    for (min, max) in [(None, None), (None, Some(5)), (Some(5), None)] {
        assert!(matches!(
            negotiate_query_version(min, max),
            Err(ClientError::QueryVersionIncompatible { .. })
        ));
    }
}

/// The typed error surfaces the client's own bounds, read from the wire
/// constant this crate depends on (never from shamir-sync).
#[test]
fn client_bounds_track_the_client_wire_constant() {
    let current = shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION as u8;
    assert_eq!(CLIENT_MIN_QUERY_VERSION, current);
    assert_eq!(CLIENT_MAX_QUERY_VERSION, current);
}
