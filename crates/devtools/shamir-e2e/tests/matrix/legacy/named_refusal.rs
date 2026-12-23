use shamir_query_types::wire::db_message::DbRequest;
use shamir_query_types::wire::preflight::decode_db_request;

use crate::common::{NAMED_PING, NUM_PING};

use super::fixture::captured_named_ping_body;

#[test]
fn named_and_numeric_decoder_controls_are_independent() {
    let captured = captured_named_ping_body();
    assert_eq!(captured, NAMED_PING);

    let err =
        decode_db_request(captured).expect_err("numeric-only decoder refuses captured named Ping");
    assert_eq!(
        err.to_string(),
        "named body refused by the numeric-only grammar: numeric request required"
    );

    let decoded_numeric = decode_db_request(NUM_PING).expect("decoder accepts numeric Ping");
    assert!(
        matches!(decoded_numeric, DbRequest::Ping),
        "numeric positive control"
    );
}
