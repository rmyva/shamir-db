//! Production-path tests over the same mock transport the VIS-5a wire
//! tests use: requests are rmp-encoded into a byte log exactly like
//! `roundtrip` encodes them, the transport timeout comes from the REAL
//! `await_pending_response` deadline machinery (never manufactured in a
//! callback), and responses are decoded from msgpack bytes.

use std::sync::{Arc, Mutex};

use shamir_query_types::admin::ChangesSinceOp;
use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchResponse, TransactionInfo, VisibilityPendingReason,
    VisibilityState, VisibilityWait,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_types::types::common::TMap;
use tokio::sync::oneshot;

use crate::builder::batch::Batch;
use crate::builder::write::{doc, insert, Insert};
use crate::client::{await_pending_response, Lifecycle};
use crate::interner_cache::InternerCacheRegistry;
use crate::receipts::{changes_since_via, execute_with_receipts_via, wait_for_visibility_via};
use crate::{ClientError, DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::write::DVal;

const BIG: u64 = 9_007_199_254_740_993; // 2^53 + 1

fn pending(visible_through: u64, reason: VisibilityPendingReason) -> VisibilityState {
    VisibilityState::Pending {
        visible_through,
        blocking_version: visible_through + 1,
        reason,
    }
}

fn shell(receipt: TransactionInfo) -> shamir_query_types::read::QueryResult {
    shamir_query_types::read::QueryResult::default().with_receipt(Some(receipt))
}

/// Always-resolving dictionary scope (FNV-1a of the spelling, mirroring the
/// query-builder test dictionary): these inserts are structural fixtures,
/// not dictionary-semantics probes.
struct FixtureDict;

impl shamir_query_builder::dict::FieldResolver for FixtureDict {
    fn field(
        &self,
        name: &str,
    ) -> Result<shamir_query_types::read::FieldId, shamir_query_builder::dict::DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        shamir_query_types::read::FieldId::new(hash)
            .ok_or(shamir_query_builder::dict::DictError::InvalidFieldId(hash))
    }
}

fn two_write_batch() -> BatchRequest {
    let mut batch = Batch::new();
    let scope = FixtureDict;
    batch
        .try_insert(
            "w1",
            insert("items").row(doc().set_dval("f", DVal::Null)),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    batch
        .try_insert(
            "w2",
            Insert::with_repo("hot", "sessions").row(doc().set_dval("f", DVal::Null)),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    batch.build()
}

fn response_with(results: impl IntoIterator<Item = (u64, TransactionInfo)>) -> BatchResponse {
    let mut map = TMap::default();
    for (slot, receipt) in results {
        map.insert(shamir_query_types::read::OpSlot(slot), shell(receipt));
    }
    BatchResponse::default()
        .with_id(0)
        .with_results(map)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default())
}

fn db_response_bytes(response: &DbResponse) -> Vec<u8> {
    wire_encode(response).unwrap()
}

/// The mock transport: records the rmp-encoded request bytes and answers
/// with the encoded response — the same encode/decode path `roundtrip`
/// uses.
fn logging_send(
    log: Arc<Mutex<Vec<Vec<u8>>>>,
    response: DbResponse,
) -> impl FnOnce(DbRequest) -> std::future::Ready<Result<DbResponse, ClientError>> {
    move |req: DbRequest| {
        log.lock().unwrap().push(wire_encode(&req).unwrap());
        let bytes = db_response_bytes(&response);
        std::future::ready(wire_decode(&bytes).map_err(|e| ClientError::Protocol(e.to_string())))
    }
}

#[tokio::test]
async fn execute_with_receipts_sends_one_implicit_execute_and_extracts() {
    let log: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let capture = log.clone();
    let mut response = response_with([
        (0, TransactionInfo::committed(7, 40, 43, true)),
        (
            1,
            TransactionInfo::committed(8, 40, 44, true)
                .with_visibility(pending(43, VisibilityPendingReason::Timeout)),
        ),
    ]);
    // A delta that the tombstoned ambient channel (§B) must NOT merge into
    // the registry: BatchResponse.6 `interner_delta` is never accepted.
    response.interner_delta.insert(
        "main".to_string(),
        shamir_query_types::batch::InternerDelta {
            epoch: 5,
            entries: vec![(1, "name".to_string())],
        },
    );
    let registry = InternerCacheRegistry::new();
    let delta = response.interner_delta.clone();
    let (batch_response, receipts) = execute_with_receipts_via(
        move |req: DbRequest| {
            capture.lock().unwrap().push(wire_encode(&req).unwrap());
            let bytes = wire_encode(&DbResponse::Batch {
                response: response.clone(),
            })
            .unwrap();
            let result = wire_decode::<DbResponse>(&bytes)
                .map_err(|e| ClientError::Protocol(e.to_string()))
                .map(|mut decoded| {
                    if let DbResponse::Batch { response } = &mut decoded {
                        assert!(
                            response.interner_delta.is_empty(),
                            "tombstoned BatchResponse.6 interner_delta must never travel on the wire"
                        );
                        // Re-attach the in-memory delta the client must ignore.
                        response.interner_delta = delta.clone();
                    }
                    decoded
                });
            std::future::ready(result)
        },
        CURRENT_QUERY_LANG_VERSION,
        Some(&registry),
        "db",
        two_write_batch(),
        Some(VisibilityWait::Bounded { timeout_ms: 0 }),
    )
    .await
    .unwrap();
    // The request ACTUALLY SENT is exactly one DbRequest::Execute with the
    // requested wait and transactional == false (decoded from wire bytes).
    let sent = log.lock().unwrap();
    assert_eq!(sent.len(), 1, "exactly one request");
    let decoded: DbRequest = wire_decode(&sent[0]).unwrap();
    let DbRequest::Execute {
        query_version,
        db,
        batch,
    } = decoded
    else {
        panic!("expected Execute, got {decoded:?}");
    };
    assert_eq!(query_version, CURRENT_QUERY_LANG_VERSION);
    assert_eq!(db, "db");
    assert_eq!(
        batch.visibility_wait,
        Some(VisibilityWait::Bounded { timeout_ms: 0 })
    );
    assert!(!batch.transactional, "never flipped transactional");
    // Interner section 1: the ambient epoch channel is tombstoned (§B3) —
    // the sent request carries NO epochs.
    assert!(
        batch.interner_epochs.is_empty(),
        "the retired interner_epochs member must never reappear on the wire"
    );
    drop(sent);
    // Interner section 2: the tombstoned response delta is ignored — it
    // never advances the cache epoch and never inserts its entries.
    let fm = registry.get_or_create("db", "main");
    assert_eq!(
        fm.epoch(),
        0,
        "tombstoned interner_delta must not advance the cache epoch"
    );
    assert_eq!(
        fm.id_of("name"),
        None,
        "tombstoned interner_delta entries must not be inserted"
    );
    assert_eq!(batch_response.interner_delta.len(), 1);
    // One visible + one pending receipt, scoped to their own repos.
    assert_eq!(receipts.len(), 2);
    let w1 = receipts.iter().find(|r| r.alias == "op0").unwrap();
    let w2 = receipts.iter().find(|r| r.alias == "op1").unwrap();
    assert_eq!(w1.visibility, VisibilityState::Visible);
    assert_eq!(w1.repo.as_deref(), Some("main"));
    assert_eq!(w2.visibility, pending(43, VisibilityPendingReason::Timeout));
    assert_eq!(w2.repo.as_deref(), Some("hot"));
    assert_eq!(batch_response.results.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn transport_timeout_sends_exactly_once_and_never_replays() {
    // The timeout is produced by the REAL `await_pending_response`
    // deadline machinery (no responder registered), never by a callback.
    let log: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let capture = log.clone();
    let result = execute_with_receipts_via(
        move |req: DbRequest| {
            capture.lock().unwrap().push(wire_encode(&req).unwrap());
            let state = Lifecycle::new();
            let (tx, rx) = oneshot::channel();
            let _ = state.pending.map.insert_sync(1, tx);
            async move {
                let payload = await_pending_response(
                    rx,
                    Some(std::time::Duration::from_millis(50)),
                    &state,
                    1,
                )
                .await?;
                rmp_serde::from_slice(&payload).map_err(ClientError::from)
            }
        },
        CURRENT_QUERY_LANG_VERSION,
        None,
        "db",
        two_write_batch(),
        Some(VisibilityWait::Bounded { timeout_ms: 0 }),
    )
    .await;
    assert!(
        matches!(result, Err(ClientError::RequestTimeout(_, _))),
        "{result:?}"
    );
    // Transport log: ONE Execute, no second attempt, no resend.
    assert_eq!(log.lock().unwrap().len(), 1);
    let decoded: DbRequest = wire_decode(&log.lock().unwrap()[0]).unwrap();
    assert!(matches!(decoded, DbRequest::Execute { ref batch, .. } if !batch.transactional));
}

#[tokio::test]
async fn changes_since_sends_the_built_execute_request_and_decodes() {
    let log: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let capture = log.clone();
    let response = DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(0)
            .with_results({
                let mut results = TMap::default();
                results.insert(
                    shamir_query_types::read::OpSlot(0),
                    shamir_query_types::read::QueryResult::default().with_records(vec![
                        shamir_query_types::read::QueryRecord::TypedReply(Box::new(
                            shamir_query_types::read::TypedReplyDto::ChangesSinceResponse(
                                crate::ChangesSinceResponse {
                                    changes_since: 41,
                                    events: Vec::new(),
                                    gap_at: None,
                                    visible_through: Some(40),
                                    lineage_id: Some("00112233445566778899aabbccddeeff".to_owned()),
                                    history_epoch: Some(7),
                                },
                            ),
                        )),
                    ]),
                );
                results
            })
            .with_execution_plan(Vec::new())
            .with_edge_provenance(TMap::default())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(TMap::default()),
    };
    let decoded = changes_since_via(
        logging_send(capture, response),
        CURRENT_QUERY_LANG_VERSION,
        "db",
        "archive",
        BIG,
        Some(7),
        true,
    )
    .await
    .unwrap();
    // The exact DbRequest::Execute the client put on the wire (decoded
    // from the logged bytes).
    let sent = log.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let DbRequest::Execute {
        query_version,
        db,
        batch,
    } = wire_decode(&sent[0]).unwrap()
    else {
        panic!("expected Execute");
    };
    assert_eq!(query_version, CURRENT_QUERY_LANG_VERSION);
    assert_eq!(db, "db");
    assert!(!batch.transactional);
    let BatchOp::ChangesSince(op) = &batch
        .queries
        .get(&shamir_query_types::read::OpSlot(0))
        .unwrap()
        .op
    else {
        panic!("expected ChangesSince op");
    };
    assert_eq!(
        *op,
        ChangesSinceOp {
            incarnations: true,
            changes_since: BIG,
            repo: "archive".into(),
            limit: Some(7),
        }
    );
    assert_eq!(
        decoded,
        crate::ChangesSinceResponse {
            changes_since: 41,
            events: Vec::new(),
            gap_at: None,
            visible_through: Some(40),
            lineage_id: Some("00112233445566778899aabbccddeeff".to_owned()),
            history_epoch: Some(7),
        }
    );
}

#[tokio::test]
async fn reconciliation_sends_the_exact_wait_for_visibility_requests() {
    let log: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let capture = log.clone();
    // The reconcile seam drives the REAL request construction: one
    // WaitForVisibility per repository at the max pending position.
    let observe = move |repo: String, version: u64| {
        let capture = capture.clone();
        async move {
            wait_for_visibility_via(
                move |req: DbRequest| {
                    capture.lock().unwrap().push(wire_encode(&req).unwrap());
                    std::future::ready(Ok::<DbResponse, ClientError>(
                        DbResponse::VisibilityObserved {
                            version,
                            visibility: VisibilityState::Visible,
                        },
                    ))
                },
                CURRENT_QUERY_LANG_VERSION,
                "db",
                &repo,
                version,
                VisibilityWait::Bounded { timeout_ms: 0 },
            )
            .await
        }
    };
    let observations = crate::reconcile_receipts(
        &[
            pending_receipt_bytes("a", Some("main"), 5),
            pending_receipt_bytes("b", Some("main"), 9),
            pending_receipt_bytes("c", Some("hot"), 3),
        ],
        observe,
    )
    .await
    .unwrap();
    let sent = log.lock().unwrap();
    assert_eq!(sent.len(), 2, "one WaitForVisibility per repository");
    let first: DbRequest = wire_decode(&sent[0]).unwrap();
    let second: DbRequest = wire_decode(&sent[1]).unwrap();
    let DbRequest::WaitForVisibility {
        query_version,
        db,
        repo,
        version,
        visibility_wait,
    } = first
    else {
        panic!("expected WaitForVisibility, got {first:?}");
    };
    assert_eq!(query_version, CURRENT_QUERY_LANG_VERSION);
    assert_eq!(db, "db");
    assert_eq!(repo, "main");
    assert_eq!(version, 9, "max pending position");
    assert_eq!(visibility_wait, VisibilityWait::Bounded { timeout_ms: 0 });
    let DbRequest::WaitForVisibility { repo, version, .. } = second else {
        panic!("expected WaitForVisibility");
    };
    assert_eq!(repo, "hot");
    assert_eq!(version, 3);
    assert_eq!(observations.len(), 2);
    assert_eq!(observations[0].visibility, VisibilityState::Visible);
}

fn pending_receipt_bytes(
    alias: &str,
    repo: Option<&str>,
    commit_version: u64,
) -> crate::AliasReceipt {
    crate::AliasReceipt {
        alias: alias.to_string(),
        transaction: TransactionInfo::committed(1, 0, commit_version, true).with_visibility(
            VisibilityState::Pending {
                visible_through: commit_version - 1,
                blocking_version: commit_version,
                reason: VisibilityPendingReason::Timeout,
            },
        ),
        visibility: VisibilityState::Pending {
            visible_through: commit_version - 1,
            blocking_version: commit_version,
            reason: VisibilityPendingReason::Timeout,
        },
        repo: repo.map(str::to_string),
    }
}
