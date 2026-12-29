//! Shared scripted-server harness for the application-schema migration
//! regression tests: a `Client::for_test` on a framed tokio duplex whose
//! peer reads the REAL outbound request frames (typed envelope decode, no
//! manual request JSON), asserts on the decoded typed admin operations and
//! answers with server-faithful TYPED reply fixtures
//! (`TypedReplyDto` status/plan/apply records) encoded straight through
//! the numeric wire codec — no direct records, no named round-trip.
//! Every await is bounded by [`bound`]; there are no sleeps and no racy
//! assertions.

use std::future::Future;
use std::time::Duration;

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_builder::ddl;
use shamir_query_builder::wire::schema_migration::SchemaMigration;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationAppliedEntry, SchemaMigrationApplyResult,
    SchemaMigrationBody, SchemaMigrationChecksumValidation, SchemaMigrationErrorCode,
    SchemaMigrationInFlight, SchemaMigrationOperationKind, SchemaMigrationPlanResult,
    SchemaMigrationPlannedOperation, SchemaMigrationPredecessor, SchemaMigrationStatusResult,
    SchemaMigrationTarget,
};
use shamir_query_types::batch::{BatchOp, BatchResponse, QueryEntry};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::{DbRequest, DbResponse, WireFault, WireFaultCode};
use shamir_transport_tcp::framing::write_frame;
use shamir_types::types::record_id::RecordId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::client::LifecycleHooks;
use crate::client::TestRequestFrame;
use crate::schema_migration::ApplicationMigrationSet;
use crate::Client;

/// No-hang bound: a revert that makes any exchange below hang fails the
/// test with a timeout instead of blocking CI.
pub(crate) const BOUND: Duration = Duration::from_secs(30);

/// The serving database identity every test targets.
pub(crate) fn target() -> SchemaMigrationTarget {
    SchemaMigrationTarget {
        database_identity: RecordId([7; 16]),
    }
}

pub(crate) const DB: &str = "migration-test-db";

/// Bound any await (client call or harness read) so a regression can never
/// hang CI.
pub(crate) async fn bound<F: Future>(fut: F) -> F::Output {
    tokio::time::timeout(BOUND, fut)
        .await
        .expect("bounded await must resolve, not hang")
}

/// Read exactly one framed [`TestRequestFrame`] and decode the typed
/// [`DbRequest`]. `None` means the peer hit EOF (deterministic
/// response-drop / no-replay probe), never a poll.
pub(crate) async fn read_request<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Option<(Option<u32>, DbRequest)> {
    let mut prefix = [0u8; 4];
    reader.read_exact(&mut prefix).await.ok()?;
    let len = u32::from_be_bytes(prefix) as usize;
    assert!(len <= 1024 * 1024, "bounded request frame from the client");
    let mut frame = vec![0; len];
    reader
        .read_exact(&mut frame)
        .await
        .expect("request frame body");
    let envelope = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
    let request = decode_db_request(&envelope.req).expect("typed DbRequest");
    Some((envelope.request_id, request))
}

/// Extract the single typed `application_schema` admin operation of a
/// scripted request together with its assigned op slot — the ACTUAL wire
/// shape the client emitted (assertions decode this; nothing hand-written).
pub(crate) fn single_admin_op(request: &DbRequest) -> (OpSlot, SchemaMigrationAdminOp) {
    let DbRequest::Execute { batch, .. } = request else {
        panic!("expected DbRequest::Execute, got {request:?}")
    };
    assert_eq!(
        batch.queries.len(),
        1,
        "each migration call sends exactly one admin operation"
    );
    let (slot, entry): (&OpSlot, &QueryEntry) =
        batch.queries.iter().next().expect("single query entry");
    let BatchOp::ApplicationSchema(op) = &entry.op else {
        panic!("expected a typed ApplicationSchema op, got {:?}", entry.op)
    };
    (*slot, op.clone())
}

/// True when the scripted request is the typed status operation.
pub(crate) fn is_status(op: &SchemaMigrationAdminOp) -> bool {
    matches!(op, SchemaMigrationAdminOp::ApplicationSchemaStatus(_))
}

/// Write one framed response envelope carrying a typed [`DbResponse`].
pub(crate) async fn respond<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    rid: Option<u32>,
    response: DbResponse,
) {
    let payload = wire_encode(&response).expect("encode DbResponse");
    let envelope = ResponseEnvelope::ok(rid, payload);
    write_frame(writer, &envelope.to_msgpack().expect("encode envelope"))
        .await
        .expect("write response frame");
}

/// The old-server refusal: a typed `unsupported_operation` wire fault.
pub(crate) async fn respond_old_server_decoder_refusal<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    rid: Option<u32>,
) {
    respond(
        writer,
        rid,
        DbResponse::Error {
            fault: Box::new(WireFault::code(WireFaultCode::UnsupportedOperation)),
        },
    )
    .await;
}

/// A general server-level `DbResponse::Error` with the typed fault code
/// and the fault's structured detail rendered as the client's message.
pub(crate) async fn respond_db_error<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    rid: Option<u32>,
    code: WireFaultCode,
) {
    respond(
        writer,
        rid,
        DbResponse::Error {
            fault: Box::new(WireFault::code(code)),
        },
    )
    .await;
}

/// A `BatchResponse` in the server's admin convention: one TYPED reply
/// record under `slot`, nothing else (the numeric wire forbids generic
/// direct records at this slot).
pub(crate) fn typed_batch_response(slot: OpSlot, reply: TypedReplyDto) -> DbResponse {
    let mut results = shamir_collections::new_map();
    results.insert(
        slot,
        QueryResult::default().with_records(vec![QueryRecord::TypedReply(Box::new(reply))]),
    );
    DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(0)
            .with_results(results)
            .with_execution_plan(Vec::new())
            .with_edge_provenance(shamir_collections::new_map())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(shamir_collections::new_map()),
    }
}

pub(crate) async fn respond_admin_payload<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    rid: Option<u32>,
    slot: OpSlot,
    op: &SchemaMigrationAdminOp,
    reply: TypedReplyDto,
) {
    // Family guard: the fixture family must match the operation family the
    // client actually sent. The frame is always written FIRST — a
    // mismatched scripted answer can never hang the exchange — and the
    // assertion afterwards pins the pairing so the mismatch still fails.
    respond(writer, rid, typed_batch_response(slot, reply.clone())).await;
    assert!(
        matches!(
            (&reply, op),
            (
                TypedReplyDto::SchemaMigrationStatusResult(_),
                SchemaMigrationAdminOp::ApplicationSchemaStatus(_)
            ) | (
                TypedReplyDto::SchemaMigrationPlanResult(_),
                SchemaMigrationAdminOp::ApplicationSchemaPlan(_)
            ) | (
                TypedReplyDto::SchemaMigrationApplyResult(_),
                SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(_)
            )
        ),
        "fixture reply family must match the scripted operation: {op:?} vs {reply:?}"
    );
}

// ── Status fixtures: mirror the server's typed status encoder ─────────────
// (head plus the additive top-level `fence_generation` and the whole
// `applied` prefix, optional unresolved event with the typed INTERNAL
// evidence marker, typed checksum-validation and error codes).

fn status_result(
    last_applied_id: Option<&str>,
    last_applied_ordinal: u64,
    last_applied_checksum: Option<[u8; 32]>,
    validation: SchemaMigrationChecksumValidation,
    in_flight: Option<SchemaMigrationInFlight>,
    fence_generation: u64,
    applied: Vec<SchemaMigrationAppliedEntry>,
) -> SchemaMigrationStatusResult {
    SchemaMigrationStatusResult {
        protocol_version: 1,
        target: target(),
        last_applied_id: last_applied_id.map(String::from),
        last_applied_ordinal,
        last_applied_checksum,
        checksum_validation: validation,
        in_flight,
        error: None,
        fence_generation,
        applied,
    }
}

fn validation_code(validation: &str) -> SchemaMigrationChecksumValidation {
    match validation {
        "valid" => SchemaMigrationChecksumValidation::Valid,
        "mismatch" => SchemaMigrationChecksumValidation::Mismatch,
        "not_checked" => SchemaMigrationChecksumValidation::NotChecked,
        other => panic!("unknown checksum-validation label: {other}"),
    }
}

/// One `applied` list entry: id, ordinal, raw checksum bytes — the typed
/// `SchemaMigrationAppliedEntry` the wire carries.
pub(crate) fn applied_entry(
    id: &str,
    ordinal: u64,
    checksum: [u8; 32],
) -> SchemaMigrationAppliedEntry {
    SchemaMigrationAppliedEntry {
        id: String::from(id),
        ordinal,
        checksum,
    }
}

/// A populated status record the R1c step 3a server emits: the head fields
/// come from the LAST entry, the top-level `fence_generation` is the
/// highest journal generation (always present, `0` only for an empty
/// journal) and the whole `applied` prefix travels in ordinal order (empty
/// list for an empty prefix). `validation` is the wire label of
/// `SchemaMigrationChecksumValidation`.
pub(crate) fn populated_status_value(
    entries: &[(&str, u64, [u8; 32])],
    fence_generation: u64,
    validation: &str,
) -> TypedReplyDto {
    let (head_id, head_ordinal, head_checksum) = entries
        .last()
        .map(|(id, ordinal, checksum)| (Some(*id), *ordinal, Some(*checksum)))
        .unwrap_or((None, 0, None));
    TypedReplyDto::SchemaMigrationStatusResult(status_result(
        head_id,
        head_ordinal,
        head_checksum,
        validation_code(validation),
        None,
        fence_generation,
        entries
            .iter()
            .map(|(id, ordinal, checksum)| applied_entry(id, *ordinal, *checksum))
            .collect(),
    ))
}

/// An empty journal (ordinal 0, no history, no unresolved event): the
/// initial baseline. The new wire always carries the top-level fence
/// generation (`0`); the `applied` list is empty. With no applied history
/// there is no persisted checksum the server could have verified, so the
/// wire reports `not_checked`, not `valid`.
pub(crate) fn empty_journal_value() -> TypedReplyDto {
    populated_status_value(&[], 0, "not_checked")
}

/// A verified applied head: single-entry prefix, the fence generation one
/// past the head's acquire — the generation the NEXT fresh apply expects.
/// Valid for a single-entry journal only (head ordinal 1): for longer
/// prefixes use [`populated_status_value`] with an entry per ordinal.
pub(crate) fn head_value(head_id: &str, head_ordinal: u64, checksum: [u8; 32]) -> TypedReplyDto {
    debug_assert_eq!(head_ordinal, 1, "single-entry head fixture only");
    populated_status_value(
        &[(head_id, head_ordinal, checksum)],
        head_ordinal + 1,
        "valid",
    )
}

/// Attach the typed `error` code record to a status fixture (the stable
/// §5.3 code label the handler echoes, e.g. `schema_migration_in_doubt`).
pub(crate) fn with_error(reply: TypedReplyDto, code: &str) -> TypedReplyDto {
    let TypedReplyDto::SchemaMigrationStatusResult(mut status) = reply else {
        panic!("status fixture is a typed status reply")
    };
    status.error = Some(match code {
        "schema_migration_in_doubt" => SchemaMigrationErrorCode::SchemaMigrationInDoubt,
        "schema_migration_in_progress" => SchemaMigrationErrorCode::SchemaMigrationInProgress,
        other => panic!("unknown schema-migration error label: {other}"),
    });
    TypedReplyDto::SchemaMigrationStatusResult(status)
}

/// Attach the unresolved event to a status fixture.
pub(crate) fn with_in_flight(
    reply: TypedReplyDto,
    flight: SchemaMigrationInFlight,
) -> TypedReplyDto {
    let TypedReplyDto::SchemaMigrationStatusResult(mut status) = reply else {
        panic!("status fixture is a typed status reply")
    };
    status.in_flight = Some(flight);
    TypedReplyDto::SchemaMigrationStatusResult(status)
}

/// The typed unresolved event: id, ordinal, optional operation index, fence
/// generation and status. The `in_doubt_reason` argument is the fixture's
/// journal-evidence prose label ONLY: the numeric wire has no prose slot
/// for it. Exactly where the server's encoder stamps it, an in-doubt or
/// failed event carries the typed INTERNAL fault marker (the journal's
/// free-form evidence prose has no typed slot on the numeric wire), so no
/// string member is emitted here.
pub(crate) fn in_flight_value(
    migration_id: &str,
    ordinal: u64,
    operation_index: Option<u32>,
    fence_generation: u64,
    status: &str,
    _in_doubt_reason: Option<&str>,
) -> SchemaMigrationInFlight {
    let in_doubt_reason = if matches!(status, "in_doubt" | "failed") {
        Some(WireFault::code(WireFaultCode::Internal))
    } else {
        None
    };
    SchemaMigrationInFlight {
        migration_id: String::from(migration_id),
        ordinal,
        operation_index,
        fence_generation,
        status: String::from(status),
        in_doubt_reason,
    }
}

// ── Apply / plan fixtures (typed DTOs) ────────────────────────────────────

/// The apply result the server answers with.
pub(crate) fn apply_result_value(
    migration_id: &str,
    ordinal: u64,
    checksum: [u8; 32],
    status: &str,
    fence_generation: Option<u64>,
) -> TypedReplyDto {
    TypedReplyDto::SchemaMigrationApplyResult(SchemaMigrationApplyResult {
        protocol_version: 1,
        migration_id: String::from(migration_id),
        ordinal,
        checksum,
        status: String::from(status),
        applied_at_unix_micros: Some(42),
        fence_generation,
        error: None,
    })
}

/// A minimal plan result for `body` under `predecessor` (no warnings, one
/// planned create-index operation).
pub(crate) fn plan_result_value(
    body: &SchemaMigrationBody,
    checksum: [u8; 32],
    predecessor: SchemaMigrationPredecessor,
) -> TypedReplyDto {
    TypedReplyDto::SchemaMigrationPlanResult(SchemaMigrationPlanResult {
        protocol_version: 1,
        migration: body.metadata.clone(),
        checksum,
        predecessor,
        operations: vec![SchemaMigrationPlannedOperation {
            operation_index: 0,
            // The operation kind travels as its stable FK1 §A.11 unsigned
            // code, never the snake_case label.
            operation_kind: SchemaMigrationOperationKind::CreateIndex,
            target: String::from("t"),
            work_bound: None,
            dependent_functions: Vec::new(),
            affected_database_registrations: Vec::new(),
        }],
        total_work_bound: None,
        warnings: Vec::new(),
        recovery_summary: None,
        requires_server_wide_fence: None,
    })
}

pub(crate) fn predecessor_value(
    migration_id: Option<&str>,
    ordinal: u64,
    checksum: [u8; 32],
) -> SchemaMigrationPredecessor {
    SchemaMigrationPredecessor {
        migration_id: migration_id.map(String::from),
        ordinal,
        checksum,
    }
}

// ── Local set construction: typed builders only ───────────────────────────

/// One valid version-1 body built from the typed DDL builders (an admitted
/// `create_index` operation).
pub(crate) fn body(id: &str, ordinal: u64) -> SchemaMigrationBody {
    // Local lowering scope: the migration body builder is pure, so field
    // spellings resolve against a deterministic in-test dictionary
    // (each name maps to a distinct nonzero id derived from its length).
    struct LenScope;
    impl shamir_query_builder::dict::FieldResolver for LenScope {
        fn field(
            &self,
            name: &str,
        ) -> Result<shamir_query_types::read::FieldId, shamir_query_builder::dict::DictError>
        {
            let id = name.len() as u64 + 1;
            shamir_query_types::read::FieldId::new(id)
                .ok_or(shamir_query_builder::dict::DictError::InvalidFieldId(id))
        }
    }
    SchemaMigration::new(id, ordinal, format!("migration {ordinal}"))
        .op(ddl::create_index(format!("ix_{id}"), "t")
            .build(&LenScope)
            .expect("create_index is an admitted migration operation"))
        .expect("typed body validates")
        .build()
        .expect("typed body validates")
}

/// A valid contiguous set from typed builder bodies.
pub(crate) fn migration_set(ids: &[&str]) -> ApplicationMigrationSet {
    ApplicationMigrationSet::new(
        ids.iter()
            .enumerate()
            .map(|(index, id)| body(id, index as u64 + 1))
            .collect(),
    )
    .expect("contiguous one-based ordinals with unique ids validate")
}

/// Spawn the client half on a fresh framed duplex (the numeric wire body
/// codec is the only surface); the caller scripts the peer halves.
pub(crate) fn client_on(
    reader: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    writer: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
) -> Client {
    Client::for_test(reader, writer, LifecycleHooks::default())
}
