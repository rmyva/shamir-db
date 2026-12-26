use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::numeric_caps::NumericPreflightError;
use shamir_query_types::wire::preflight::raw_cursor::walk_raw_body;
use shamir_query_types::wire::preflight::{
    check_numeric_root, decode_db_request, peek_query_version, RequestDecodeError,
};
use shamir_query_types::wire::DbRequest;

/// A refusal for a bound rather than for the shape of the body.
fn is_bound(error: &RequestDecodeError) -> bool {
    error.nesting_limit().is_some()
        || matches!(
            error,
            RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(_))
        )
}

/// `decode_db_request`: no panic, a stable round trip, and a preflight that
/// accepts whatever the full decoder reads.
pub fn check(data: &[u8]) -> bool {
    let _ = peek_query_version(data);
    let decoded = decode_db_request(data);
    if let Ok(request) = &decoded {
        let first = wire_encode(request).expect("a decoded request encodes");
        let again = decode_db_request(&first).expect("an encoded request decodes");
        let second = wire_encode(&again).expect("a decoded request encodes");
        assert_eq!(first, second, "request bytes change on a second round trip");
        assert_eq!(format!("{request:?}"), format!("{again:?}"));
    }
    // The full decoder alone is run only behind the depth walk, as in production.
    if check_numeric_root(data).is_ok() && walk_raw_body(data).is_ok() {
        if let Ok(full) = wire_decode::<DbRequest>(data) {
            if let Err(error) = &decoded {
                assert!(
                    !matches!(
                        error,
                        RequestDecodeError::NumericCaps(NumericPreflightError::Truncated)
                    ),
                    "preflight calls a decodable body truncated"
                );
            }
            let canonical = wire_encode(&full).expect("a decoded request encodes");
            if let Err(error) = decode_db_request(&canonical) {
                assert!(
                    is_bound(&error),
                    "preflight refuses the canonical form of a decodable request: {error}"
                );
            }
        }
    }
    decoded.is_ok()
}
