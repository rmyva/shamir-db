use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::DbRequest;

use crate::wire::admin::{issue_rest_nonces, open_rest_session};

#[test]
fn rest_session_builders_round_trip_on_the_numeric_wire() {
    let open = wire_encode(&open_rest_session("db.example.com:8443")).expect("encode");
    assert!(matches!(
        wire_decode::<DbRequest>(&open).expect("decode"),
        DbRequest::OpenRestSession { authority } if authority == "db.example.com:8443"
    ));
    let issue = wire_encode(&issue_rest_nonces(4)).expect("encode");
    assert!(matches!(
        wire_decode::<DbRequest>(&issue).expect("decode"),
        DbRequest::IssueRestNonces { count: 4 }
    ));
}
