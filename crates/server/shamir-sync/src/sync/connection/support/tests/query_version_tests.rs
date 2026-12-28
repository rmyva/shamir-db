//! Query-version gate tests.
//!
//! HONEST LIMIT (E): these tests exercise the `checked_query_version` gate
//! that the request routes call. The production call sites themselves (the
//! per-route handlers in `connection`) run the gate inline; the private
//! handshake/run helpers are not referenceable from here, so a revert that
//! re-routes a call site around `checked_query_version` is NOT directly
//! discriminated by this file — the gate function's own contract is.

use crate::connection::checked_query_version;
use crate::version::{
    query_version_range, CURRENT_QUERY_LANG_VERSION, SUPPORTED_QUERY_LANG_VERSIONS,
};

#[test]
fn rv_server_9b8fc4f8_wire_query_version_rejects_u8_overflow() {
    assert_eq!(checked_query_version(255), Ok(255));
    assert!(checked_query_version(256).is_err());
}

/// The announced range is the min of the supported list and the current
/// version, both fitting u8; the current version is itself supported, so
/// min <= max and max equals what the request gate accepts.
#[test]
fn query_version_range_announces_min_and_current_max() {
    let (min, max) = query_version_range();
    let expected_min = SUPPORTED_QUERY_LANG_VERSIONS
        .iter()
        .copied()
        .min()
        .expect("non-empty supported list") as u8;
    assert_eq!(min, expected_min);
    assert_eq!(max as u32, CURRENT_QUERY_LANG_VERSION);
    assert!(SUPPORTED_QUERY_LANG_VERSIONS.contains(&CURRENT_QUERY_LANG_VERSION));
    assert!(min <= max, "min must not exceed the announced max");
}
