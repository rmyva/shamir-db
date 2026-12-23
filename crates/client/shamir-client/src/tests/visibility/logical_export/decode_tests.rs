//! The online logical-dump export operations send the TYPED
//! `StartExport` / `ExportStatus` / `CancelExport` batch operations through
//! the real framed duplex and decode the ACTUAL emitted op (envelope
//! placeholder database, scope, options) plus the typed receipts from
//! server-faithful `QueryValue::Map` fixtures (named serde fields, integer
//! counters, snake_case phase/failure strings). Negative arms prove the
//! decode fails CLOSED on a two-record result, a non-direct record, an
//! unknown receipt field — the payload is otherwise a VALID done receipt,
//! so the failure is attributable solely to the unknown field even if
//! `deny_unknown_fields` were ever lifted — and a missing result — the
//! `ClientError::Db` code
//! and message of a definitive rejection are preserved verbatim.

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_transport_tcp::framing::write_frame;
use std::future::Future;

use shamir_query_builder::ddl::migration;
use shamir_query_types::admin::{ExportPhase, ExportStartReceipt, ExportStatusReceipt};
use shamir_query_types::batch::{BatchOp, BatchResponse, QueryEntry};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use crate::error::ClientError;
use crate::tests::schema_migration::harness::{client_on, read_request, respond, respond_db_error};

const ENVELOPE_DB: &str = "export-envelope-placeholder";

async fn respond_named_direct<W: tokio::io::AsyncWriteExt + Unpin>(
    writer: &mut W,
    rid: Option<u32>,
    slot: OpSlot,
    payload: QueryValue,
) {
    // Build the legacy NAMED-root reply frame WITHOUT serializing the
    // QueryRecord (Direct rows are local-only): encode the payload QueryValue
    // via named msgpack and hand-assemble a string-keyed map body.
    let payload_bytes = rmp_serde::to_vec_named(&payload).expect("payload QueryValue encodes");
    let payload_value = rmpv::decode::read_value(&mut std::io::Cursor::new(&payload_bytes))
        .expect("payload msgpack decodes to rmpv");
    let body_value = rmpv::Value::Map(vec![
        (
            rmpv::Value::String("kind".into()),
            rmpv::Value::String("batch".into()),
        ),
        (
            rmpv::Value::String("response".into()),
            rmpv::Value::Map(vec![
                (
                    rmpv::Value::String("id".into()),
                    rmpv::Value::Integer(rmpv::Integer::from(0)),
                ),
                (
                    rmpv::Value::String("results".into()),
                    rmpv::Value::Map(vec![(
                        rmpv::Value::Integer(rmpv::Integer::from(slot.0)),
                        rmpv::Value::Map(vec![(
                            rmpv::Value::String("records".into()),
                            rmpv::Value::Array(vec![payload_value]),
                        )]),
                    )]),
                ),
            ]),
        ),
    ]);
    let mut body = Vec::new();
    rmpv::encode::write_value(&mut body, &body_value).expect("named body encodes");
    let envelope = ResponseEnvelope::ok(rid, body);
    write_frame(
        writer,
        &envelope.to_msgpack().expect("response envelope encodes"),
    )
    .await
    .expect("write named response frame");
}

/// Numeric-wire fixture record for the refusal arms: a tag-24 scalar row
/// is encodable on the numeric wire yet is never a typed receipt record.
fn numeric_row_record() -> QueryRecord {
    QueryRecord::Result(DVal::Int(1), None)
}

async fn respond_typed_admin_payload<W: tokio::io::AsyncWriteExt + Unpin>(
    writer: &mut W,
    rid: Option<u32>,
    slot: OpSlot,
    op: &BatchOp,
    payload: QueryValue,
) {
    let record = match op {
        BatchOp::StartExport(_) => rmp_serde::to_vec_named(&payload)
            .ok()
            .and_then(|bytes| rmp_serde::from_slice::<ExportStartReceipt>(&bytes).ok())
            .map(|receipt| {
                QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStartReceipt(receipt)))
            }),
        BatchOp::ExportStatus(_) => rmp_serde::to_vec_named(&payload)
            .ok()
            .and_then(|bytes| rmp_serde::from_slice::<ExportStatusReceipt>(&bytes).ok())
            .map(|receipt| {
                QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(receipt)))
            }),
        BatchOp::CancelExport(_) => rmp_serde::to_vec_named(&payload)
            .ok()
            .and_then(|bytes| {
                rmp_serde::from_slice::<shamir_query_types::admin::ExportCancelReceipt>(&bytes).ok()
            })
            .map(|receipt| {
                QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportCancelReceipt(receipt)))
            }),
        _ => None,
    }
    .expect("every export op carries a typed reply");
    let mut results = shamir_collections::new_map();
    results.insert(
        slot,
        QueryResult {
            records: vec![record],
            ..QueryResult::default()
        },
    );
    let response = BatchResponse {
        id: 0,
        results,
        execution_plan: Vec::new(),
        edge_provenance: shamir_collections::new_map(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: shamir_collections::new_map(),
    };
    respond(writer, rid, DbResponse::Batch { response }).await;
}

/// Extract the envelope database, alias and typed batch operation of a
/// scripted request (the ACTUAL wire shape the client emitted — nothing
/// hand-written).
fn export_op(request: &DbRequest) -> (String, OpSlot, BatchOp) {
    let DbRequest::Execute { db, batch, .. } = request else {
        panic!("expected DbRequest::Execute, got {request:?}")
    };
    assert_eq!(
        batch.queries.len(),
        1,
        "each export call sends exactly one admin operation"
    );
    let (slot, entry): (&OpSlot, &QueryEntry) =
        batch.queries.iter().next().expect("single query entry");
    (db.clone(), *slot, entry.op.clone())
}

fn str_value(text: &str) -> QueryValue {
    QueryValue::Str(text.to_string())
}

fn receipt_map(fields: &[(&str, QueryValue)]) -> QueryValue {
    let mut map = shamir_collections::new_map();
    for (name, value) in fields {
        map.insert((*name).to_string(), value.clone());
    }
    QueryValue::Map(map)
}

/// The server-faithful done receipt fixture every negative arm reuses —
/// a FULLY valid `ExportStatusReceipt` map, so any failure a negative
/// fixture induces is attributable ONLY to the fault under test.
fn valid_done_status_payload() -> QueryValue {
    receipt_map(&[
        ("export_id", str_value("exp-1")),
        ("phase", str_value("done")),
        ("sections", QueryValue::Int(12)),
        ("items", QueryValue::Int(340)),
        ("bytes", QueryValue::Int(8192)),
        ("artifact_name", str_value("dump-2026.opaque")),
    ])
}

/// Bound any await in THIS file (client call or harness read) by the
/// file's own 120 s budget: the shared schema-migration harness `bound`
/// inherits that folder's 30 s `BOUND`, which is below the at-least-120 s
/// CI hang-detector budget this file must honor (the Windows runner can
/// be up to 10x slower).
async fn bound<F: Future>(fut: F) -> F::Output {
    tokio::time::timeout(EXPORT_BOUND, fut)
        .await
        .expect("bounded await must resolve, not hang")
}

/// A start call sends the typed `StartExport` op — the envelope database is
/// the node-local placeholder while the export scope travels flat inside
/// the op — and decodes the typed start receipt.
#[tokio::test]
async fn start_export_sends_typed_op_and_decodes_receipt() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = bound(read_request(&mut reader))
            .await
            .expect("peer reads the start request");
        let (envelope_db, slot, op) = export_op(&request);
        assert_eq!(envelope_db, ENVELOPE_DB, "envelope db is the placeholder");
        assert_eq!(slot, OpSlot(0), "the single op is assigned slot 0");
        let BatchOp::StartExport(start) = &op else {
            panic!("expected a typed StartExport op");
        };
        assert_eq!(start.database, "live-db");
        assert_eq!(start.repo.as_deref(), Some("repo-one"));
        assert_eq!(start.table.as_deref(), Some("table-one"));
        assert!(start.schema_only);
        assert!(!start.include_artifacts);
        respond_typed_admin_payload(
            &mut writer,
            rid,
            slot,
            &op,
            receipt_map(&[("export_id", str_value("exp-1"))]),
        )
        .await;
    });
    let start = migration::start_export("live-db")
        .repo("repo-one")
        .table("table-one")
        .schema_only(true);
    let receipt = bound(client.start_export(ENVELOPE_DB, start))
        .await
        .expect("start receipt decodes");
    assert_eq!(receipt.export_id, "exp-1");
    bound(peer).await.expect("peer task");
}

/// Status decodes phase, integer counters, the opaque artifact name in the
/// done phase and the typed failure string in the failed phase.
#[tokio::test]
async fn status_decodes_phase_counters_and_failure_strings() {
    let cases = vec![
        (
            vec![
                ("phase", str_value("waiting_for_gate")),
                ("sections", QueryValue::Int(0)),
                ("items", QueryValue::Int(0)),
                ("bytes", QueryValue::Int(0)),
            ],
            ExportPhase::WaitingForGate,
        ),
        (
            vec![
                ("phase", str_value("exporting")),
                ("sections", QueryValue::Int(3)),
                ("items", QueryValue::Int(120)),
                ("bytes", QueryValue::Int(4096)),
            ],
            ExportPhase::Exporting,
        ),
        (
            vec![
                ("phase", str_value("done")),
                ("sections", QueryValue::Int(12)),
                ("items", QueryValue::Int(340)),
                ("bytes", QueryValue::Int(8192)),
                ("artifact_name", str_value("dump-2026.opaque")),
            ],
            ExportPhase::Done,
        ),
        (
            vec![
                ("phase", str_value("failed")),
                ("sections", QueryValue::Int(0)),
                ("items", QueryValue::Int(0)),
                ("bytes", QueryValue::Int(0)),
                ("failure", str_value("timed_out")),
            ],
            ExportPhase::Failed,
        ),
        (
            vec![
                ("phase", str_value("cancelled")),
                ("sections", QueryValue::Int(0)),
                ("items", QueryValue::Int(0)),
                ("bytes", QueryValue::Int(0)),
            ],
            ExportPhase::Cancelled,
        ),
    ];
    for (fields, phase) in cases {
        let mut all = vec![("export_id", str_value("exp-1"))];
        all.extend(fields);
        let payload = receipt_map(&all);
        let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
        let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
        let client = client_on(client_reader, client_to_server);
        let peer = tokio::spawn(async move {
            let mut writer = server_writer;
            let mut reader = server_reader;
            let (rid, request) = bound(read_request(&mut reader))
                .await
                .expect("peer reads the status request");
            let (_, slot, op) = export_op(&request);
            assert_eq!(slot, OpSlot(0), "the single op is assigned slot 0");
            assert!(matches!(op, BatchOp::ExportStatus(_)), "typed status op");
            respond_typed_admin_payload(&mut writer, rid, slot, &op, payload).await;
        });
        let receipt = bound(client.export_status(ENVELOPE_DB))
            .await
            .expect("status receipt decodes");
        assert_eq!(receipt.phase, phase);
        if receipt.phase == ExportPhase::Exporting {
            assert_eq!(
                (receipt.sections, receipt.items, receipt.bytes),
                (3, 120, 4096)
            );
        }
        if receipt.phase == ExportPhase::Done {
            assert_eq!(receipt.artifact_name.as_deref(), Some("dump-2026.opaque"));
            assert_eq!(
                (receipt.sections, receipt.items, receipt.bytes),
                (12, 340, 8192)
            );
        }
        if receipt.phase == ExportPhase::Failed {
            assert_eq!(
                receipt.failure,
                Some(shamir_query_types::admin::ExportFailure::TimedOut)
            );
        }
        bound(peer).await.expect("peer task");
    }
}

/// A definitive typed server fault keeps its stable code; nothing is
/// retried client-side.
#[tokio::test]
async fn db_error_preserves_typed_code_and_message() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, _request) = bound(read_request(&mut reader))
            .await
            .expect("peer reads the start request");
        respond_db_error(&mut writer, rid, WireFaultCode::Internal).await;
    });
    let error = bound(client.start_export(ENVELOPE_DB, migration::start_export("live-db")))
        .await
        .expect_err("definitive rejection");
    match error {
        ClientError::Db { code, message, .. } => {
            assert_eq!(code, "internal");
            assert_eq!(message, "an internal server error occurred (internal)");
        }
        other => panic!("expected the preserved Db error, got {other:?}"),
    }
    bound(peer).await.expect("peer task");
}

/// A result carrying MORE than one record fails CLOSED: the client accepts
/// exactly the single typed record of the server's one-result dispatch
/// convention, nothing wider.
#[tokio::test]
async fn two_record_result_fails_closed() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = bound(read_request(&mut reader))
            .await
            .expect("peer reads the status request");
        let (_, slot, _) = export_op(&request);
        let record = QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(
            ExportStatusReceipt {
                export_id: "exp-1".into(),
                phase: ExportPhase::Done,
                sections: 0,
                items: 0,
                bytes: 0,
                artifact_name: None,
                failure: None,
            },
        )));
        let mut results = shamir_collections::new_map();
        results.insert(
            slot,
            QueryResult {
                records: vec![record.clone(), record],
                ..QueryResult::default()
            },
        );
        let response = BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        };
        respond(&mut writer, rid, DbResponse::Batch { response }).await;
    });
    let error = bound(client.export_status(ENVELOPE_DB))
        .await
        .expect_err("fail closed");
    let ClientError::Protocol(text) = error else {
        panic!("expected a typed protocol failure");
    };
    assert!(
        text.contains("exactly one record"),
        "the failure names the violated shape: {text}"
    );
    bound(peer).await.expect("peer task");
}

/// A NON-typed record fails CLOSED; the error names the local alias and
/// carries no peer payload. The numeric wire carries the refusal as a
/// tag-24 scalar row — encodable, yet never a receipt carrier.
#[tokio::test]
async fn non_direct_record_fails_closed() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = bound(read_request(&mut reader))
            .await
            .expect("peer reads the status request");
        let (_, slot, _) = export_op(&request);
        let mut results = shamir_collections::new_map();
        results.insert(
            slot,
            QueryResult {
                records: vec![numeric_row_record()],
                ..QueryResult::default()
            },
        );
        let response = BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        };
        respond(&mut writer, rid, DbResponse::Batch { response }).await;
    });
    let error = bound(client.export_status(ENVELOPE_DB))
        .await
        .expect_err("fail closed");
    let ClientError::Protocol(text) = error else {
        panic!("expected a typed protocol failure");
    };
    assert_eq!(
        text, "export_status numeric row record is not a typed receipt record",
        "the exact static shape refusal, no peer payload echoed: {text}"
    );
    bound(peer).await.expect("peer task");
}

/// A numeric client receiving the retired NAMED direct receipt map (here
/// carrying an extra `path` field) fails CLOSED at the strict numeric reply
/// boundary: the named surface is removed, so the payload is never decoded
/// and the static refusal never echoes the peer value.
#[tokio::test]
async fn unknown_receipt_field_fails_closed_without_echo() {
    let mut payload = valid_done_status_payload();
    let QueryValue::Map(ref mut fields) = payload else {
        unreachable!()
    };
    fields.insert("path".into(), str_value("/srv/private/out"));
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, _request) = bound(read_request(&mut reader))
            .await
            .expect("peer reads the status request");
        respond_named_direct(&mut writer, rid, OpSlot(0), payload).await;
    });
    let error = bound(client.export_status(ENVELOPE_DB))
        .await
        .expect_err("fail closed");
    assert_eq!(
        error.to_string(),
        "decode: strict decode refused: the reply is keyed by text, not by numeric field ids"
    );
    assert!(!format!("{error:?}").contains("/srv/private/out"));
    bound(peer).await.expect("peer task");
}

/// A response without the operation alias fails CLOSED — the client does
/// not guess which result to decode, so the one-result leniency applies
/// only to the exact op slot it sent. The peer answers the one-result
/// dispatch convention faithfully: exactly ONE result, one direct record,
/// a FULLY valid done `ExportStatusReceipt` — but under a WRONG slot.
/// The failure must therefore be the STATIC missing-slot error naming
/// only the local slot, with the valid payload never decoded and never
/// echoed: a decoder that accepted an arbitrary sole slot would decode
/// this fixture and fail the test.
#[tokio::test]
async fn missing_result_fails_closed() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = bound(read_request(&mut reader))
            .await
            .expect("peer reads the status request");
        let (_, slot, _) = export_op(&request);
        assert_eq!(slot, OpSlot(0), "the sent op is assigned slot 0");
        let record = QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(
            ExportStatusReceipt {
                export_id: "exp-1".into(),
                phase: ExportPhase::Done,
                sections: 12,
                items: 340,
                bytes: 8192,
                artifact_name: Some("dump-2026.opaque".into()),
                failure: None,
            },
        )));
        let mut results = shamir_collections::new_map();
        results.insert(
            OpSlot(1),
            QueryResult {
                records: vec![record],
                ..QueryResult::default()
            },
        );
        let response = BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        };
        respond(&mut writer, rid, DbResponse::Batch { response }).await;
    });
    let error = bound(client.export_status(ENVELOPE_DB))
        .await
        .expect_err("fail closed");
    let ClientError::Protocol(text) = error else {
        panic!("expected a typed protocol failure");
    };
    // STATIC exact message: the local slot and alias only, no peer value echoed.
    assert_eq!(
        text, "op slot 0 (export_status) result missing from batch response",
        "the exact static missing-slot error, nothing decoded from the peer: {text}"
    );
    assert!(!text.contains("dump-2026.opaque"));
    bound(peer).await.expect("peer task");
}

/// Wait bound for the whole file: at least 120 s (the CI hang-detector
/// budget; the Windows runner can be up to 10x slower). The file-local
/// `bound` helper above wraps every await in it; the lost-start test
/// below adds explicit per-phase timeouts with the same value.
const EXPORT_BOUND: std::time::Duration = std::time::Duration::from_secs(120);

/// A start whose response future is dropped AFTER the request was fully
/// sent is resolved by `export_status` on the SAME session — the client
/// never resends the start: the peer sees exactly the status operation
/// next (no second start) and answers with the job's stable receipt.
#[tokio::test]
async fn dropped_start_response_future_resolves_via_same_session_status() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let (start_seen, start_seen_rx) = tokio::sync::oneshot::channel();
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (_start_rid, request) = tokio::time::timeout(EXPORT_BOUND, read_request(&mut reader))
            .await
            .expect("bounded start read")
            .expect("peer reads the start request");
        let (envelope_db, slot, _) = export_op(&request);
        assert_eq!(envelope_db, ENVELOPE_DB);
        assert_eq!(slot, OpSlot(0));
        start_seen
            .send(())
            .expect("the caller is still waiting on the start send");
        // The caller drops its start future; the NEXT request on this
        // session must be the status resolution, NOT a resent start.
        let (rid, request) = tokio::time::timeout(EXPORT_BOUND, read_request(&mut reader))
            .await
            .expect("bounded status read")
            .expect("session still usable after the dropped start future");
        let (_, slot, op) = export_op(&request);
        assert_eq!(slot, OpSlot(0), "exactly status next, never a resend");
        assert!(matches!(op, BatchOp::ExportStatus(_)), "typed status op");
        respond_typed_admin_payload(
            &mut writer,
            rid,
            slot,
            &op,
            receipt_map(&[
                ("export_id", str_value("exp-9")),
                ("phase", str_value("exporting")),
                ("sections", QueryValue::Int(4)),
                ("items", QueryValue::Int(5)),
                ("bytes", QueryValue::Int(6)),
            ]),
        )
        .await;
    });
    let start = migration::start_export("live-db");
    // The select (and the peer join below) are bounded by the same
    // CI-hang-detector budget as every other await in this test.
    tokio::time::timeout(EXPORT_BOUND, async {
        // The owning `Box::pin` lives only inside this scope: dropping the
        // scope's binding drops the UNDERLYING start future (a bare
        // `tokio::pin!` would shadow it and dropping the `Pin<&mut>` would
        // leave the future alive).
        let mut start_fut = Box::pin(client.start_export(ENVELOPE_DB, start));
        tokio::select! {
            out = &mut start_fut => {
                panic!("start returned before the deliberate drop: {out:?}")
            }
            signal = start_seen_rx => {
                signal.expect("peer signalled the complete start send");
            }
        }
        // End of scope: the complete request is on the wire and the owning
        // future (task, retry logic and all) is dropped here.
    })
    .await
    .expect("bounded start-send wait");
    let receipt = tokio::time::timeout(EXPORT_BOUND, client.export_status(ENVELOPE_DB))
        .await
        .expect("bounded status call")
        .expect("status resolves the uncertain start");
    assert_eq!(receipt.export_id, "exp-9");
    assert_eq!(receipt.phase, ExportPhase::Exporting);
    assert_eq!((receipt.sections, receipt.items, receipt.bytes), (4, 5, 6));
    assert_eq!(receipt.artifact_name, None);
    assert_eq!(receipt.failure, None);
    tokio::time::timeout(EXPORT_BOUND, peer)
        .await
        .expect("bounded peer join")
        .expect("peer task");
}

/// Cancel sends the typed `CancelExport` op and decodes the typed
/// cancelled receipt.
#[tokio::test]
async fn cancel_sends_typed_op_and_decodes_receipt() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = bound(read_request(&mut reader))
            .await
            .expect("peer reads the cancel request");
        let (envelope_db, slot, op) = export_op(&request);
        assert_eq!(envelope_db, ENVELOPE_DB);
        assert_eq!(slot, OpSlot(0));
        assert!(matches!(op, BatchOp::CancelExport(_)), "typed cancel op");
        respond_typed_admin_payload(
            &mut writer,
            rid,
            slot,
            &op,
            receipt_map(&[("cancelled", QueryValue::Bool(true))]),
        )
        .await;
    });
    let receipt = bound(client.cancel_export(ENVELOPE_DB))
        .await
        .expect("cancel receipt decodes");
    assert!(receipt.cancelled);
    bound(peer).await.expect("peer task");
}

/// The numeric wire cannot carry a legacy direct receipt map at all
/// (`QueryRecord::Direct` refuses numeric row encoding), so the numeric
/// refusal arm is exercised with the nearest encodable non-typed carrier:
/// a tag-24 scalar row must still be refused as a receipt.
#[tokio::test]
async fn numeric_export_refuses_a_numeric_row_record() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = bound(read_request(&mut reader))
            .await
            .expect("read numeric status request");
        let (_, slot, _) = export_op(&request);
        let mut results = shamir_collections::new_map();
        results.insert(
            slot,
            QueryResult {
                records: vec![numeric_row_record()],
                ..QueryResult::default()
            },
        );
        let response = BatchResponse {
            id: 0,
            results,
            execution_plan: Vec::new(),
            edge_provenance: shamir_collections::new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: shamir_collections::new_map(),
        };
        respond(&mut writer, rid, DbResponse::Batch { response }).await;
    });
    let error = bound(client.export_status(ENVELOPE_DB))
        .await
        .expect_err("a numeric row record is not a receipt");
    assert!(
        matches!(&error, ClientError::Protocol(message) if message == "export_status numeric row record is not a typed receipt record"),
        "numeric row record is rejected by the receipt decode without echo: {error:?}"
    );
    bound(peer).await.expect("peer task");
}

/// The historical name records the RETIRED contract: the legacy NAMED
/// direct receipt map is removed (FK1 flag day), so a numeric client that
/// receives it must refuse it closed at the strict numeric reply boundary
/// instead of decoding a receipt.
#[tokio::test]
async fn named_export_still_accepts_legacy_direct_receipt_map() {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = client_on(client_reader, client_to_server);
    let peer = tokio::spawn(async move {
        let mut writer = server_writer;
        let mut reader = server_reader;
        let (rid, request) = bound(read_request(&mut reader))
            .await
            .expect("read numeric status request");
        let (_, slot, _) = export_op(&request);
        respond_named_direct(&mut writer, rid, slot, valid_done_status_payload()).await;
    });
    let error = bound(client.export_status(ENVELOPE_DB))
        .await
        .expect_err("the retired named direct receipt map must be refused");
    assert_eq!(
        error.to_string(),
        "decode: strict decode refused: the reply is keyed by text, not by numeric field ids"
    );
    bound(peer).await.expect("peer task");
}
