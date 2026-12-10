use shamir_query_types::wire::codec::{wire_decode, StrictIdsError};
use shamir_query_types::wire::db_message::DbRequest;

use crate::common::{NAMED_PING, NUM_PING};

use super::fixture::captured_named_ping_body;

#[test]
fn numeric_strict_decoder_refuses_captured_legacy_named_request() {
    let captured = captured_named_ping_body();
    assert_eq!(captured, NAMED_PING);
    assert_eq!(
        wire_decode::<DbRequest>(NUM_PING).expect("dual-mode numeric positive control"),
        DbRequest::Ping,
        "numeric success remains a positive control, separate from named refusal"
    );
    assert!(
        matches!(
            wire_decode::<DbRequest>(captured),
            Err(StrictIdsError::InvalidIdentifier)
        ),
        "strict numeric decoder rejects the captured named identifier"
    );
    assert_eq!(
        rmp_serde::from_slice::<DbRequest>(captured)
            .expect("named decoder accepts captured request"),
        DbRequest::Ping,
        "the legacy named decoder still accepts the same fixture"
    );
}
