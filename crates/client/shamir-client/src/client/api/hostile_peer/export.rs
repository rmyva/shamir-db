//! Hostile-input tests for the PUBLIC export consumer path
//! ([`Client::export_status`] → `execute` → the private
//! `export_receipt` decode). The peer is a server-faithful producer:
//! it reads the REAL typed request, asserts the sent alias, and answers
//! with typed [`DbResponse`] fixtures built the way the migration
//! harness builds them — never hand-typed wire bytes. The hostile cases
//! corrupt the receipt SHAPE (missing/extra alias, record count,
//! record kind, unknown fields) one axis at a time; every refusal must
//! be the exact static [`ClientError::Protocol`] the decoder documents
//! (no serde detail leaked). One valid receipt is the accepted control.

use shamir_collections::new_map;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::admin::{ExportPhase, ExportStatusReceipt};
use shamir_query_types::batch::{BatchOp, BatchResponse, QueryEntry};
use shamir_query_types::read::TypedReplyDto;
use shamir_query_types::read::{QueryRecord, QueryResult};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_transport_tcp::framing::write_frame;
use shamir_types::types::value::QueryValue;

use crate::error::ClientError;
use crate::tests::schema_migration::harness::{bound, client_on, read_request, respond};

use shamir_query_types::read::OpSlot;
const SLOT: OpSlot = OpSlot(0);
const SLOT_OTHER: OpSlot = OpSlot(1);

/// Server-faithful receipt fixture: every required field of the typed
/// `ExportStatusReceipt` with serde field names (the server's encoder).
fn receipt_value() -> QueryValue {
    let mut map = new_map();
    map.insert(
        String::from("export_id"),
        QueryValue::Str(String::from("job-1")),
    );
    map.insert(
        String::from("phase"),
        // Snake_case wire name of a REAL `ExportPhase` variant — `running`
        // is not an enumerated phase and would fail the typed decode.
        QueryValue::Str(String::from("exporting")),
    );
    map.insert(String::from("sections"), QueryValue::Int(2));
    map.insert(String::from("items"), QueryValue::Int(40));
    map.insert(String::from("bytes"), QueryValue::Int(4096));
    QueryValue::Map(map)
}

/// One-result direct-record batch response under `alias` (harness
/// producer convention).
fn batch_with(slot: shamir_query_types::read::OpSlot, record: QueryRecord) -> DbResponse {
    let mut results = shamir_collections::new_map();
    results.insert(
        slot,
        QueryResult {
            records: vec![record],
            ..QueryResult::default()
        },
    );
    DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        },
    }
}

fn typed_batch_with(slot: shamir_query_types::read::OpSlot, reply: TypedReplyDto) -> DbResponse {
    let mut results = shamir_collections::new_map();
    results.insert(
        slot,
        QueryResult {
            records: vec![QueryRecord::TypedReply(Box::new(reply))],
            ..QueryResult::default()
        },
    );
    DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        },
    }
}

async fn scripted_status(
    peer_reply: DbResponse,
) -> Result<shamir_query_types::admin::ExportStatusReceipt, ClientError> {
    scripted_status_with_codec(peer_reply, BodyCodec::Numeric).await
}

async fn scripted_status_with_codec(
    peer_reply: DbResponse,
    codec: BodyCodec,
) -> Result<shamir_query_types::admin::ExportStatusReceipt, ClientError> {
    let (to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = crate::Client::for_test_with_auth_and_codec(
        client_reader,
        to_server,
        crate::client::LifecycleHooks::default(),
        crate::client::AuthKind::Scram,
        codec,
    );
    // The client call and the peer script run under ONE `tokio::join!`:
    // the request only reaches the wire while the client future is polled.
    let (result, ()) = tokio::join!(bound(client.export_status("export-db")), async {
        let Some((rid, request)) = bound(read_request(&mut server_reader)).await else {
            panic!("peer hit EOF before the export_status request arrived");
        };
        // The ACTUAL outbound op: one typed export_status entry under the
        // documented alias (decoded, never guessed).
        let DbRequest::Execute { batch, .. } = &request else {
            panic!("expected DbRequest::Execute, got {request:?}")
        };
        assert_eq!(batch.queries.len(), 1, "single-op export batch");
        let (slot, entry): (&shamir_query_types::read::OpSlot, &QueryEntry) =
            batch.queries.iter().next().expect("one query entry");
        assert_eq!(
            *slot,
            shamir_query_types::read::OpSlot(0),
            "the single op is assigned slot 0"
        );
        assert!(
            matches!(&entry.op, BatchOp::ExportStatus(_)),
            "expected a typed ExportStatus op, got {:?}",
            entry.op
        );
        if codec == BodyCodec::Numeric {
            respond(&mut server_writer, rid, peer_reply).await;
        } else {
            let payload = rmp_serde::to_vec_named(&peer_reply).expect("named peer reply encodes");
            let envelope = ResponseEnvelope::ok(rid, payload);
            write_frame(
                &mut server_writer,
                &envelope.to_msgpack().expect("response envelope encodes"),
            )
            .await
            .expect("write named peer response");
        }
    });
    result
}

#[tokio::test]
async fn valid_receipt_is_accepted() {
    let receipt = scripted_status(typed_batch_with(
        SLOT,
        TypedReplyDto::ExportStatusReceipt(ExportStatusReceipt {
            export_id: "job-1".into(),
            phase: ExportPhase::Exporting,
            sections: 2,
            items: 40,
            bytes: 4096,
            artifact_name: None,
            failure: None,
        }),
    ))
    .await
    .expect("valid receipt must decode");
    assert_eq!(receipt.export_id, "job-1");
    assert_eq!(receipt.phase, ExportPhase::Exporting);
    assert_eq!(receipt.sections, 2);
    assert_eq!(receipt.items, 40);
    assert_eq!(receipt.bytes, 4096);
    assert_eq!(receipt.artifact_name, None);
    assert_eq!(receipt.failure, None);
}

#[tokio::test]
async fn missing_alias_is_exact_static_refusal() {
    let valid_reply = QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(
        ExportStatusReceipt {
            export_id: "job-1".into(),
            phase: ExportPhase::Exporting,
            sections: 2,
            items: 40,
            bytes: 4096,
            artifact_name: None,
            failure: None,
        },
    )));
    let err = scripted_status(batch_with(SLOT_OTHER, valid_reply))
        .await
        .expect_err("missing slot must refuse");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(
                message,
                "op slot 0 (export_status) result missing from batch response"
            );
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn extra_result_alias_is_exact_static_refusal() {
    let mut reply = batch_with(
        SLOT,
        QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(
            ExportStatusReceipt {
                export_id: "job-1".into(),
                phase: ExportPhase::Exporting,
                sections: 2,
                items: 40,
                bytes: 4096,
                artifact_name: None,
                failure: None,
            },
        ))),
    );
    let DbResponse::Batch { response } = &mut reply else {
        panic!("fixture is a batch")
    };
    response
        .results
        .insert(shamir_query_types::read::OpSlot(1), QueryResult::default());
    let err = scripted_status(reply)
        .await
        .expect_err("extra slot must refuse");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(
                message,
                "export_status result must be the ONLY result in the batch response"
            );
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn two_records_are_exact_static_refusal() {
    let mut reply = batch_with(
        SLOT,
        QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(
            ExportStatusReceipt {
                export_id: "job-1".into(),
                phase: ExportPhase::Exporting,
                sections: 2,
                items: 40,
                bytes: 4096,
                artifact_name: None,
                failure: None,
            },
        ))),
    );
    let DbResponse::Batch { response } = &mut reply else {
        panic!("fixture is a batch")
    };
    let result = response
        .results
        .get_mut(&shamir_query_types::read::OpSlot(0))
        .expect("seeded result");
    result.records.push(QueryRecord::TypedReply(Box::new(
        TypedReplyDto::ExportStatusReceipt(ExportStatusReceipt {
            export_id: "job-1".into(),
            phase: ExportPhase::Exporting,
            sections: 2,
            items: 40,
            bytes: 4096,
            artifact_name: None,
            failure: None,
        }),
    )));
    let err = scripted_status(reply)
        .await
        .expect_err("two records must refuse");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(message, "export_status must carry exactly one record");
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn non_direct_record_is_exact_static_refusal() {
    // A tag-24 scalar row is encodable on the numeric wire yet is never a
    // typed receipt carrier — the exact static refusal must name it.
    let err = scripted_status(batch_with(
        SLOT,
        QueryRecord::Result(shamir_query_types::write::DVal::Int(1), None),
    ))
    .await
    .expect_err("a non-typed record must refuse");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(
                message,
                "export_status numeric row record is not a typed receipt record"
            );
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn non_map_direct_record_is_exact_static_refusal() {
    let err = scripted_status_with_codec(
        batch_with(SLOT, QueryRecord::Direct(QueryValue::Int(1))),
        BodyCodec::Named,
    )
    .await
    .expect_err("a non-map direct record must refuse");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(message, "export_status payload is not a direct map record");
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn wrong_shaped_map_is_exact_static_decode_refusal() {
    // deny_unknown_fields on the typed receipt: an extra key must fail closed.
    let mut hostile = receipt_value();
    let QueryValue::Map(ref mut map) = hostile else {
        panic!("fixture is a map")
    };
    map.insert(String::from("smuggled"), QueryValue::Str(String::from("x")));
    let err = scripted_status_with_codec(
        batch_with(SLOT, QueryRecord::Direct(hostile)),
        BodyCodec::Named,
    )
    .await
    .expect_err("unknown fields must refuse");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(message, "export_status payload decode failed");
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

#[tokio::test]
async fn missing_required_field_is_exact_static_decode_refusal() {
    let mut malformed_payload = receipt_value();
    let QueryValue::Map(ref mut payload) = malformed_payload else {
        unreachable!()
    };
    payload.shift_remove("phase");
    let err = scripted_status_with_codec(
        batch_with(SLOT, QueryRecord::Direct(malformed_payload)),
        BodyCodec::Named,
    )
    .await
    .expect_err("a missing required field must refuse");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(message, "export_status payload decode failed");
        }
        other => panic!("expected Protocol, got {other}"),
    }
}

/// The refused/malformed response must not satisfy a DIFFERENT
/// consumer either: a Batch-op `execute` answered with a Pong fails
/// with the exact `expected Batch response` refusal (the ping-shaped
/// reply cannot be reused for the batch arm of `roundtrip`).
#[tokio::test]
async fn pong_reply_does_not_satisfy_the_batch_consumer() {
    let (to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, to_server);
    let (err, ()) = tokio::join!(bound(client.export_status("export-db")), async {
        let Some((rid, _)) = bound(read_request(&mut server_reader)).await else {
            panic!("peer hit EOF before the export_status request arrived");
        };
        respond(&mut server_writer, rid, DbResponse::Pong).await;
    });
    let err = err.expect_err("a Pong must refuse the batch arm");
    match err {
        ClientError::Protocol(message) => {
            assert_eq!(message, "expected Batch response");
        }
        other => panic!("expected Protocol, got {other}"),
    }
}
