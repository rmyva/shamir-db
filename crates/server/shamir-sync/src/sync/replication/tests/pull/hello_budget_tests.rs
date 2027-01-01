use shamir_query_types::wire::codec::wire_encoded_len;
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::{DbResponse, WireFaultCode};

use crate::sync::replication::transport::source::bound_hello_reply;

#[test]
fn hello_fits_at_exact_boundary_and_refuses_one_byte_over() {
    let response = DbResponse::Repl(ReplResponse::Hello {
        leader_epoch: 3,
        repos: Vec::new(),
    });
    let encoded_len = wire_encoded_len(&response).expect("empty Hello encodes");

    assert!(matches!(
        bound_hello_reply(
            ReplResponse::Hello {
                leader_epoch: 3,
                repos: Vec::new(),
            },
            encoded_len,
        ),
        ReplResponse::Hello { leader_epoch: 3, repos } if repos.is_empty()
    ));
    assert!(matches!(
        bound_hello_reply(
            ReplResponse::Hello {
                leader_epoch: 3,
                repos: Vec::new(),
            },
            encoded_len - 1,
        ),
        ReplResponse::Error {
            leader_epoch: 3,
            fault_code: WireFaultCode::ResultTooLarge
        }
    ));
}
