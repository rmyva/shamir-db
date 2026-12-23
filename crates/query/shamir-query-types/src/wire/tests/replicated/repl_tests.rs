//! Round-trip tests for the `Repl` variant of `DbRequest`/`DbResponse`.
//!
//! The nested enums (`DbRequest::Repl` around `ReplRequest`; same for
//! responses) must survive a `wire_encode` -> `wire_decode` round-trip with
//! full structural equality. This is the main acceptance gate from the R0-a
//! brief.

use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::db_message::{DbRequest, DbResponse};
use crate::wire::repl::{
    follower_of, seed_hold_of, REPL_CAP_FOLLOWER_PREFIX, REPL_CAP_IDENTITY_FENCE,
    REPL_CAP_SEED_HOLD_PREFIX,
};
use crate::wire::repl::{ReplRepoInfo, ReplRequest, ReplResponse, ReplTableInfo};

fn table_info() -> ReplTableInfo {
    ReplTableInfo {
        table: "rows".into(),
        incarnation: [7; 16],
    }
}

fn roundtrip_db_request(req: &DbRequest) -> DbRequest {
    let bytes = wire_encode(req).expect("serialize");
    wire_decode(&bytes).expect("deserialize")
}

fn roundtrip_db_response(resp: &DbResponse) -> DbResponse {
    let bytes = wire_encode(resp).expect("serialize");
    wire_decode(&bytes).expect("deserialize")
}

/// Outer variant id of a `{id: payload}` numeric frame.
fn variant_id<T: serde::Serialize>(value: &T) -> u64 {
    let bytes = wire_encode(value).expect("serialize");
    let root = rmpv::decode::read_value(&mut &bytes[..]).expect("numeric MessagePack");
    root.as_map().expect("enum envelope")[0]
        .0
        .as_u64()
        .expect("variant id")
}

#[test]
fn repl_hello_request_roundtrip() {
    let inner = ReplRequest::Hello {
        proto_ver: 1,
        node_id: "follower-7".into(),
        capabilities: None,
    };
    let req = DbRequest::Repl(inner.clone());
    let back = roundtrip_db_request(&req);
    match back {
        DbRequest::Repl(ReplRequest::Hello {
            proto_ver, node_id, ..
        }) => {
            assert_eq!((proto_ver, node_id), (1, "follower-7".to_string()));
        }
        other => panic!("expected Repl(Hello), got {other:?}"),
    }
    // Confirm the outer variant id lands correctly on the wire.
    assert_eq!(variant_id(&req), 8);
    // And that the inner enum is untouched by the wrapper.
    assert_eq!(
        inner,
        ReplRequest::Hello {
            proto_ver: 1,
            node_id: "follower-7".into(),
            capabilities: None,
        }
    );
}

#[test]
fn repl_pull_request_roundtrip_with_wait() {
    let req = DbRequest::Repl(ReplRequest::Pull {
        db: "app".into(),
        repo: "main".into(),
        from_version: 100,
        limit: 256,
        wait_ms: Some(500),
        capabilities: None,
    });
    match roundtrip_db_request(&req) {
        DbRequest::Repl(ReplRequest::Pull {
            db,
            repo,
            from_version,
            limit,
            wait_ms,
            ..
        }) => {
            assert_eq!(db, "app");
            assert_eq!(repo, "main");
            assert_eq!(from_version, 100);
            assert_eq!(limit, 256);
            assert_eq!(wait_ms, Some(500));
        }
        other => panic!("expected Repl(Pull), got {other:?}"),
    }
}

#[test]
fn repl_pull_request_roundtrip_without_wait() {
    let req = DbRequest::Repl(ReplRequest::Pull {
        db: "app".into(),
        repo: "main".into(),
        from_version: 0,
        limit: 10,
        wait_ms: None,
        capabilities: None,
    });
    match roundtrip_db_request(&req) {
        DbRequest::Repl(ReplRequest::Pull { wait_ms, .. }) => {
            assert_eq!(wait_ms, None, "wait_ms must stay None");
        }
        other => panic!("expected Repl(Pull), got {other:?}"),
    }
}

#[test]
fn repl_hello_response_roundtrip_with_repos() {
    let resp = DbResponse::Repl(ReplResponse::Hello {
        leader_epoch: 42,
        repos: vec![ReplRepoInfo {
            tables: vec![table_info()],
            repo_lineage_id: None,
            settled_version: None,
            publications: Vec::new(),
            schema_digest: None,
            history_epoch: None,
            gap_first: None,
            gap_through: None,
            db: "app".into(),
            repo: "main".into(),
            current_version: 1234,
            journal_floor: 0,
        }],
    });
    match roundtrip_db_response(&resp) {
        DbResponse::Repl(ReplResponse::Hello {
            leader_epoch,
            repos,
        }) => {
            assert_eq!(leader_epoch, 42);
            assert_eq!(repos.len(), 1);
            assert_eq!(
                repos[0],
                ReplRepoInfo {
                    tables: vec![table_info()],
                    repo_lineage_id: None,
                    settled_version: None,
                    publications: Vec::new(),
                    schema_digest: None,
                    history_epoch: None,
                    gap_first: None,
                    gap_through: None,
                    db: "app".into(),
                    repo: "main".into(),
                    current_version: 1234,
                    journal_floor: 0,
                }
            );
        }
        other => panic!("expected Repl(Hello), got {other:?}"),
    }
    assert_eq!(variant_id(&resp), 19);
}

#[test]
fn repl_pull_response_roundtrip_with_events_and_gap() {
    let resp = DbResponse::Repl(ReplResponse::Pull {
        repo_lineage_id: None,
        schema_digest: None,
        history_epoch: None,
        gap_first: None,
        gap_through: None,
        leader_epoch: 7,
        events: vec![0x01, 0x02, 0x03, 0xDE, 0xAD],
        gap_at: Some(50),
        current_version: 999,
    });
    match roundtrip_db_response(&resp) {
        DbResponse::Repl(ReplResponse::Pull {
            leader_epoch,
            events,
            gap_at,
            current_version,
            ..
        }) => {
            assert_eq!(leader_epoch, 7);
            assert_eq!(events, vec![0x01, 0x02, 0x03, 0xDE, 0xAD]);
            assert_eq!(gap_at, Some(50));
            assert_eq!(current_version, 999);
        }
        other => panic!("expected Repl(Pull), got {other:?}"),
    }
}

#[test]
fn repl_pull_response_roundtrip_without_gap() {
    let resp = DbResponse::Repl(ReplResponse::Pull {
        repo_lineage_id: None,
        schema_digest: None,
        history_epoch: None,
        gap_first: None,
        gap_through: None,
        leader_epoch: 7,
        events: vec![],
        gap_at: None,
        current_version: 999,
    });
    match roundtrip_db_response(&resp) {
        DbResponse::Repl(ReplResponse::Pull { gap_at, events, .. }) => {
            assert_eq!(gap_at, None);
            assert!(events.is_empty());
        }
        other => panic!("expected Repl(Pull), got {other:?}"),
    }
}

#[test]
fn repl_error_response_roundtrip() {
    let resp = DbResponse::Repl(ReplResponse::Error {
        leader_epoch: 3,
        fault_code: crate::wire::WireFaultCode::Internal,
    });
    match roundtrip_db_response(&resp) {
        DbResponse::Repl(ReplResponse::Error {
            leader_epoch,
            fault_code,
        }) => {
            assert_eq!(leader_epoch, 3);
            assert_eq!(fault_code, crate::wire::WireFaultCode::Internal);
        }
        other => panic!("expected Repl(Error), got {other:?}"),
    }
}

/// S5c-X 2c: the `capabilities` field is additive. A Hello written without
/// the member (an OLD peer) decodes with `capabilities == None`, and a
/// new-shape Hello round-trips the capability list. Also pins the
/// `REPL_CAP_IDENTITY_FENCE` constant value (wire contract).
#[test]
fn repl_hello_capabilities_additive_serde() {
    assert_eq!(REPL_CAP_IDENTITY_FENCE, "identity_fence");

    // {0: {0: 1, 1: "old"}}: Hello without member 2 (`capabilities`).
    let old_shape = [0x81, 0x00, 0x82, 0x00, 0x01, 0x01, 0xa3, b'o', b'l', b'd'];
    match wire_decode::<ReplRequest>(&old_shape).expect("decode old-shape hello") {
        ReplRequest::Hello { capabilities, .. } => {
            assert_eq!(capabilities, None, "missing member must decode as None");
        }
        other => panic!("expected Hello, got {other:?}"),
    }

    // New shape: capability list survives a full round-trip.
    let req = ReplRequest::Hello {
        proto_ver: 1,
        node_id: "follower-7".into(),
        capabilities: Some(vec![REPL_CAP_IDENTITY_FENCE.to_string()]),
    };
    let bytes = wire_encode(&req).expect("serialize new-shape hello");
    match wire_decode::<ReplRequest>(&bytes).expect("decode new-shape hello") {
        ReplRequest::Hello { capabilities, .. } => {
            assert_eq!(
                capabilities,
                Some(vec![REPL_CAP_IDENTITY_FENCE.to_string()])
            );
        }
        other => panic!("expected Hello, got {other:?}"),
    }
}

#[test]
fn seed_hold_capability_names_only_a_manifest_digest() {
    assert_eq!(REPL_CAP_SEED_HOLD_PREFIX, "seed_hold:");
    let digest = "a1".repeat(32);
    let capabilities = vec![
        REPL_CAP_IDENTITY_FENCE.to_string(),
        format!("{REPL_CAP_SEED_HOLD_PREFIX}{digest}"),
    ];
    assert_eq!(seed_hold_of(Some(&capabilities)), Some(digest.as_str()));
    assert_eq!(seed_hold_of(None), None);
    assert_eq!(seed_hold_of(Some(&capabilities[..1])), None);
    let short = vec![format!("{REPL_CAP_SEED_HOLD_PREFIX}abc")];
    assert_eq!(seed_hold_of(Some(&short)), None);
}

#[test]
fn follower_capability_names_a_hex_id_and_a_printable_node() {
    assert_eq!(REPL_CAP_FOLLOWER_PREFIX, "follower:");
    let named = |value: &str| vec![format!("{REPL_CAP_FOLLOWER_PREFIX}{value}")];
    let parsed = named("0af3@node-1");
    assert_eq!(follower_of(Some(&parsed)), Some(("0af3", "node-1")));
    let unprintable = named("0af3@node\n1");
    assert_eq!(follower_of(Some(&unprintable)), Some(("0af3", "")));
    for refused in [
        "0af3",
        "@node",
        "xyz@node",
        &format!("{}@n", "a".repeat(65)),
    ] {
        assert_eq!(follower_of(Some(&named(refused))), None, "{refused}");
    }
    assert_eq!(follower_of(None), None);
}
