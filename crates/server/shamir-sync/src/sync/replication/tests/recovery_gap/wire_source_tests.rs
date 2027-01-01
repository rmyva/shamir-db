use shamir_client::ClientError;
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::WireFaultCode;

use crate::sync::replication::error::ReplError;
use crate::sync::replication::transport::prod_factory::should_drop_session;
use crate::sync::replication::transport::wire_source::map_hello_result;

#[test]
fn early_result_too_large_response_keeps_the_live_session() {
    let reply = map_hello_result(Ok(ReplResponse::Error {
        leader_epoch: 9,
        fault_code: WireFaultCode::ResultTooLarge,
    }));

    assert!(matches!(
        &reply,
        Ok(ReplResponse::Error {
            leader_epoch: 9,
            fault_code: WireFaultCode::ResultTooLarge
        })
    ));
    assert!(!should_drop_session(&reply));
}

#[test]
fn final_result_too_large_refusal_keeps_the_live_session() {
    let reply = map_hello_result(Err(ClientError::Db {
        code: WireFaultCode::ResultTooLarge.label().to_owned(),
        message: "response too large".into(),
        fault: None,
        outcome: shamir_client::LostOutcome::NothingApplied,
    }));

    assert!(matches!(&reply, Err(ReplError::ReplyTooLarge)));
    assert!(!should_drop_session(&reply));
}

#[test]
fn other_final_db_errors_still_drop_the_session() {
    let reply = map_hello_result(Err(ClientError::Db {
        code: WireFaultCode::AccessDenied.label().to_owned(),
        message: "denied".into(),
        fault: None,
        outcome: shamir_client::LostOutcome::NothingApplied,
    }));

    assert!(matches!(&reply, Err(ReplError::Transport(_))));
    assert!(should_drop_session(&reply));
}
