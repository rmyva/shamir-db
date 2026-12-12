use shamir_query_types::wire::db_message::DbRequest;
use shamir_query_types::wire::preflight::{decode_db_request, BodyCodec};

use crate::common::{NAMED_PING, NUM_PING};

use super::fixture::captured_named_ping_body;

#[test]
fn named_and_numeric_positive_controls_use_dual_decoder() {
    let captured = captured_named_ping_body();
    assert_eq!(captured, NAMED_PING);

    let decoded_named =
        decode_db_request(captured).expect("dual decoder accepts captured named Ping");
    assert_eq!(decoded_named.codec, BodyCodec::Named);
    assert!(
        matches!(decoded_named.request, DbRequest::Ping),
        "named positive control"
    );

    let decoded_numeric = decode_db_request(NUM_PING).expect("dual decoder accepts numeric Ping");
    assert_eq!(decoded_numeric.codec, BodyCodec::Numeric);
    assert!(
        matches!(decoded_numeric.request, DbRequest::Ping),
        "numeric positive control"
    );
}
