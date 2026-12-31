use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::repl::{ReplRepoInfo, ReplResponse};

use crate::db_handler::handlers::repl_handler::checked_hello_response;

/// Verify the exact MessagePack overhead and the inclusive size boundary.
#[test]
fn hello_frame_budget_accounts_for_encoded_wrappers() {
    let repos = [ReplRepoInfo {
        db: "app".into(),
        repo: "main".into(),
        current_version: 0,
        journal_floor: 0,
        repo_lineage_id: None,
        history_epoch: None,
        gap_first: None,
        gap_through: None,
        schema_digest: Some("d".repeat(64 * 1024)),
        settled_version: Some(0),
        publications: Vec::new(),
        tables: Vec::new(),
    }];
    let response = shamir_query_types::wire::DbResponse::Repl(ReplResponse::Hello {
        leader_epoch: 1,
        repos: repos.to_vec(),
    });
    let body_size = encode_reply(&response).expect("response encodes").len();
    assert!(body_size > u16::MAX as usize);
    let expected_frame = ResponseEnvelope::ok(
        Some(u32::MAX),
        encode_reply(&response).expect("response encodes"),
    )
    .to_msgpack()
    .expect("response envelope encodes");
    let expected_size = expected_frame.len();

    assert!(matches!(
        checked_hello_response(1, repos.to_vec(), expected_size),
        Ok(ReplResponse::Hello { .. })
    ));
    assert_eq!(
        checked_hello_response(1, repos.to_vec(), expected_size - 1),
        Err(shamir_query_types::wire::WireFaultCode::ResultTooLarge)
    );
}
