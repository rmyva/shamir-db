//! The single reply-decode entry and request encode entry for DB wire bodies
//! (wire-dict-3, client side).

use std::borrow::Cow;

use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::read::query_record::{ProducerRole, QueryRecord};
use shamir_query_types::read::select::SelectItem;
use shamir_query_types::read::{OpSlot, TypedReplyDto};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::{decode_future_fault, unknown_fault_label, FutureFault};
use shamir_query_types::wire::{DbRequest, DbResponse};

#[cfg(test)]
use shamir_connect::common::proof_envelope::ProofRequestFrame;

use crate::client::api::request::grant_projection::project_checked_grants;
use crate::client::subscription::{
    batch_results_span, check_reply_slots, classify_root, map_member, skip_value, CheckedSlot,
    ExpectedSlot, MemberKey, RootClass, SlotScanError,
};
use crate::error::{reply_decode_refusal, ClientError};
use crate::LostOutcome;

/// Decode a reply body into a typed `DbResponse`. Classification, full-body
/// depth validation and decoding all happen at the shared peer-byte boundary.
pub(crate) fn decode_db_response(body: &[u8]) -> Result<DbResponse, ClientError> {
    shamir_query_types::wire::preflight::decode_db_response(body).map_err(reply_decode_refusal)
}

/// [`decode_db_response`], keeping the error reply of a newer server: unknown
/// members are dropped, an unregistered code becomes `unknown_fault(N)`.
pub(crate) fn decode_reply_of_any_version(body: &[u8]) -> Result<DbResponse, ClientError> {
    match decode_db_response(body) {
        Ok(DbResponse::Error { fault }) if fault.raw_code.is_some() => {
            let number = fault.number();
            Err(ClientError::Db {
                code: unknown_fault_label(number),
                message: format!("fault code {number} of a newer server"),
                fault: None,
                // The request classifier replaces this provisional outcome.
                outcome: LostOutcome::NothingApplied,
            })
        }
        Ok(response) => Ok(response),
        Err(refusal) => match decode_future_fault(body) {
            Some(FutureFault::Known(fault)) => Ok(DbResponse::Error { fault }),
            Some(FutureFault::Unknown(number)) => Err(ClientError::Db {
                code: unknown_fault_label(number),
                message: format!("fault code {number} of a newer server"),
                fault: None,
                // The request classifier replaces this provisional outcome.
                outcome: LostOutcome::NothingApplied,
            }),
            None => Err(refusal),
        },
    }
}

/// The expected-slot reader, installed BEFORE general DB projection: the
/// request-derived subscription slots are enforced against the raw reply
/// body first (refusals surface as typed protocol errors and never retry
/// the write), then the ordinary numeric decode runs, and the typed values
/// are set at their designated aliases only. The exact ids come back in the
/// `CheckedSlot` list — never through the lossy named integer. Whole-request
/// DB errors fall through unchanged.
pub(crate) fn decode_db_response_checked(
    body: &[u8],
    expected: &[ExpectedSlot],
) -> Result<(DbResponse, Vec<CheckedSlot>), ClientError> {
    let slots = check_reply_slots(body, expected)?;
    let mut response = decode_reply_of_any_version(body)?;
    project_checked_grants(&mut response, &slots);
    Ok((response, slots))
}

/// Producer-directed row validation (numeric replies): re-decode every
/// returned record envelope through `QueryRecord::decode_for_producer`
/// against the producer role the EXECUTED request declares for that op slot. The generic numeric decode
/// stays context-free (tag 22/23/24 all decode); this pass refuses a reply
/// whose row tag does not match the request's op — a typed protocol error,
/// never a silent mis-read and never a retry. Ops whose producer role is
/// not derivable (admin/DDL/subscription/…) are skipped: the shared
/// generic decode stays authoritative for them. Non-numeric replies and
/// non-batch requests are no-ops.
pub(crate) fn validate_records_for_ops(
    body: &[u8],
    batch: &BatchRequest,
) -> Result<(), ClientError> {
    if classify_root(body) != RootClass::NumericMap {
        return Ok(());
    }
    let Some(results) = batch_results_span(body) else {
        // No batch root / no results map: a whole-request DB error or
        // another non-batch family — decode_db_response owns it.
        return Ok(());
    };
    for (slot, entry) in batch.queries.iter() {
        let roles = producer_roles(&entry.op);
        if roles.is_empty() {
            continue;
        }
        let Some(query_result) =
            map_member(results, MemberKey::Id(slot.0)).map_err(records_refusal)?
        else {
            // Skipped / suppressed / filtered-out slot: nothing to validate.
            continue;
        };
        let Some(records) =
            map_member(query_result, MemberKey::Id(QUERY_RECORDS_ID)).map_err(records_refusal)?
        else {
            continue;
        };
        for element in raw_array_elements(records).map_err(records_refusal)? {
            let mut decoded = Err(String::from("no declared producer role matched"));
            for role in &roles {
                if let Ok(record) = QueryRecord::decode_for_producer(element, *role) {
                    decoded = Ok(record);
                    break;
                }
            }
            decoded.map_err(|reason| {
                ClientError::Protocol(format!(
                    "op slot {} reply record does not match its producer role: {reason}",
                    slot.0
                ))
            })?;
        }
    }
    Ok(())
}

/// Numeric field id of `QueryResult::records`.
const QUERY_RECORDS_ID: u64 = 1;

/// The producer roles a batch op declares for its returned row tags, where
/// they are derivable client-side. A full (`SELECT *`) read — an empty
/// items list or ANY `All` item, mirroring the engine's `is_select_all` —
/// returns tag-22 rows; a pure field projection returns tag-23 rows;
/// aggregates/computed/function/expression items may fall back to a tag-24
/// scalar, and any read may answer with a tag-24 scalar/non-map row (the
/// engine emits them for `SELECT *` and plain projections too); every DML
/// write may answer with its tag-22 map row (with the original record id)
/// or a tag-24 scalar output. A reply matching ANY of the op's declared
/// roles is accepted; ops whose roles are not derivable
/// (admin/DDL/subscription/…) are skipped by the caller.
fn producer_roles(op: &BatchOp) -> Vec<ProducerRole> {
    match op {
        BatchOp::Read(query) => {
            let mut roles = Vec::with_capacity(3);
            // SELECT *: empty items or any All item (engine is_select_all).
            if query.select.items.is_empty()
                || query
                    .select
                    .items
                    .iter()
                    .any(|item| matches!(item, SelectItem::All))
            {
                roles.push(ProducerRole::Full);
            }
            if query.select.items.iter().any(|item| {
                matches!(
                    item,
                    SelectItem::Aggregate { .. }
                        | SelectItem::AggregateFn { .. }
                        | SelectItem::CountAll { .. }
                        | SelectItem::Function { .. }
                        | SelectItem::Expression { .. }
                )
            }) {
                // Aggregate/computed reads may fall back to a scalar output.
                roles.push(ProducerRole::Scalar);
            }
            // Non-empty items without All are a projection.
            if !query.select.items.is_empty() {
                roles.push(ProducerRole::Projection);
            }
            if roles.is_empty() {
                // No items and no All marker is still SELECT *; keep the
                // engine's empty-items rule total.
                roles.push(ProducerRole::Full);
            }
            if !roles.contains(&ProducerRole::Scalar) {
                // Reads emit tag-24 non-map rows (scalar/array) too.
                roles.push(ProducerRole::Scalar);
            }
            roles
        }
        BatchOp::Insert(_) | BatchOp::Update(_) | BatchOp::Set(_) | BatchOp::Delete(_) => {
            vec![ProducerRole::Dml, ProducerRole::Scalar]
        }
        _ => Vec::new(),
    }
}

fn records_refusal(_: SlotScanError) -> ClientError {
    ClientError::Protocol(
        "reply record validation refused: malformed numeric reply body".to_owned(),
    )
}

/// Iterate the elements of a raw MessagePack array span, returning each
/// element's borrowed bytes. Truncated, non-array, or over-counted spans
/// are malformed.
fn raw_array_elements(span: &[u8]) -> Result<Vec<&[u8]>, SlotScanError> {
    let (count, header) = match span.first() {
        Some(&marker @ 0x90..=0x9f) => (usize::from(marker & 0x0f), 1usize),
        Some(0xdc) => {
            let bytes = span.get(1..3).ok_or(SlotScanError::Malformed)?;
            ((usize::from(bytes[0]) << 8) | usize::from(bytes[1]), 3usize)
        }
        Some(0xdd) => {
            let bytes = span.get(1..5).ok_or(SlotScanError::Malformed)?;
            (
                (usize::from(bytes[0]) << 24)
                    | (usize::from(bytes[1]) << 16)
                    | (usize::from(bytes[2]) << 8)
                    | usize::from(bytes[3]),
                5usize,
            )
        }
        _ => return Err(SlotScanError::Malformed),
    };
    let mut rest = span.get(header..).ok_or(SlotScanError::Malformed)?;
    if count > rest.len() {
        return Err(SlotScanError::Malformed);
    }
    let mut elements = Vec::with_capacity(count);
    for _ in 0..count {
        let consumed = skip_value(rest, 1)?;
        if consumed == 0 || consumed > rest.len() {
            return Err(SlotScanError::Malformed);
        }
        elements.push(&rest[..consumed]);
        rest = &rest[consumed..];
    }
    Ok(elements)
}

/// Encode one `DbRequest` body into the caller's buffer with the shared
/// numeric [`wire_encode`]; scratch-buffer reuse and allocation oracles
/// unchanged. No fallback between codecs.
pub(crate) fn encode_request_into<T: serde::Serialize>(
    buf: &mut Vec<u8>,
    request: &T,
) -> Result<(), ClientError> {
    let encoded = wire_encode(request).map_err(ClientError::Encode)?;
    buf.extend_from_slice(&encoded);
    Ok(())
}

pub(crate) fn stamp_query_version(req: &DbRequest, major: u32) -> Cow<'_, DbRequest> {
    match req {
        DbRequest::WaitForVisibility { query_version, .. }
        | DbRequest::Execute { query_version, .. }
        | DbRequest::TxBegin { query_version, .. }
        | DbRequest::TxExecute { query_version, .. }
        | DbRequest::TxCommit { query_version, .. }
        | DbRequest::CreateCursor { query_version, .. } => {
            if *query_version == major {
                Cow::Borrowed(req)
            } else {
                let mut stamped = req.clone();
                if let DbRequest::WaitForVisibility { query_version, .. }
                | DbRequest::Execute { query_version, .. }
                | DbRequest::TxBegin { query_version, .. }
                | DbRequest::TxExecute { query_version, .. }
                | DbRequest::TxCommit { query_version, .. }
                | DbRequest::CreateCursor { query_version, .. } = &mut stamped
                {
                    *query_version = major;
                }
                Cow::Owned(stamped)
            }
        }
        _ => Cow::Borrowed(req),
    }
}

pub(crate) fn encode_stamped_request_into(
    buf: &mut Vec<u8>,
    request: &DbRequest,
    major: u32,
) -> Result<(), ClientError> {
    let stamped = stamp_query_version(request, major);
    encode_request_into(buf, &stamped)
}

/// Extract the single typed reply record at the exact builder-assigned op
/// slot. A missing slot, any record count other than one, or any non-typed
/// record kind is a typed protocol refusal naming the expected family.
pub(crate) fn typed_reply_record<'a>(
    response: &'a BatchResponse,
    slot: OpSlot,
    family: &str,
) -> Result<&'a TypedReplyDto, ClientError> {
    let result = response.results.get(&slot).ok_or_else(|| {
        ClientError::Protocol(format!(
            "{family}: result for op slot {} missing from batch response",
            slot.0
        ))
    })?;
    let [record] = result.records.as_slice() else {
        return Err(ClientError::Protocol(format!(
            "{family}: op slot {} must carry exactly one typed reply record",
            slot.0
        )));
    };
    let QueryRecord::TypedReply(reply) = record else {
        return Err(ClientError::Protocol(format!(
            "{family}: op slot {} payload is not the expected typed reply record",
            slot.0
        )));
    };
    Ok(reply)
}

/// Name the typed reply family that arrived (diagnostics for refusals).
pub(crate) fn typed_reply_tag(reply: &TypedReplyDto) -> &'static str {
    match reply {
        TypedReplyDto::ExportStartReceipt(_) => "ExportStartReceipt",
        TypedReplyDto::ExportStatusReceipt(_) => "ExportStatusReceipt",
        TypedReplyDto::ExportCancelReceipt(_) => "ExportCancelReceipt",
        TypedReplyDto::ChangesSinceResponse(_) => "ChangesSinceResponse",
        TypedReplyDto::SchemaMigrationApplyResult(_) => "SchemaMigrationApplyResult",
        TypedReplyDto::SchemaMigrationPlanResult(_) => "SchemaMigrationPlanResult",
        TypedReplyDto::SchemaMigrationStatusResult(_) => "SchemaMigrationStatusResult",
        TypedReplyDto::ListSubscriptions(_) => "ListSubscriptions",
        TypedReplyDto::ListPublications(_) => "ListPublications",
        TypedReplyDto::ListIndexes(_) => "ListIndexes",
        TypedReplyDto::RepoReceipt(_) => "RepoReceipt",
        TypedReplyDto::AccessTree(_) => "AccessTree",
        TypedReplyDto::AccessAck(_) => "AccessAck",
        TypedReplyDto::FunctionValidatorReceipt(_) => "FunctionValidatorReceipt",
        TypedReplyDto::SchemaReceipt(_) => "SchemaReceipt",
        TypedReplyDto::BufferConfig(_) => "BufferConfig",
        TypedReplyDto::SeedRepositoryStatusLive(_) => "SeedRepositoryStatusLive",
        TypedReplyDto::DescribeTable(_) => "DescribeTable",
        TypedReplyDto::ListDirectory(_) => "ListDirectory",
        TypedReplyDto::DictionaryReceipt(_) => "DictionaryReceipt",
        TypedReplyDto::BackupReceipt(_) => "BackupReceipt",

        // `TypedReplyDto` is `#[non_exhaustive]`: unknown payloads are named
        // "Unknown" instead of silently reporting a known family.
        _ => "Unknown",
    }
}

#[cfg(test)]
fn proof_decode_error(error: shamir_connect::Error) -> ClientError {
    ClientError::Protocol(format!("proof request decode: {error}"))
}

/// Test-only decoded view of a proof-bearing request frame, for tests that
/// inspect what the client actually put on the wire.
#[cfg(test)]
pub(crate) struct TestRequestFrame {
    pub(crate) request_id: Option<u32>,
    pub(crate) req: Vec<u8>,
    pub(crate) sequence: u64,
    pub(crate) handle_digest: [u8; 32],
    pub(crate) generation: u64,
    pub(crate) connection_nonce: [u8; 32],
    pub(crate) generation_nonce: [u8; 32],
    proof_valid: bool,
}

#[cfg(test)]
impl TestRequestFrame {
    pub(crate) fn from_msgpack(buf: &[u8]) -> Result<Self, ClientError> {
        let frame = match ProofRequestFrame::from_msgpack(buf) {
            Ok(frame) => frame,
            Err(error) => return Err(proof_decode_error(error)),
        };
        let envelope = frame.envelope();
        let proof_valid = frame.verify(&crate::client::test_holder_verifier());
        Ok(Self {
            request_id: envelope.request_id,
            req: envelope.body.clone(),
            sequence: envelope.sequence,
            handle_digest: *envelope.handle_digest.as_bytes(),
            generation: envelope.generation,
            connection_nonce: envelope.connection_nonce,
            generation_nonce: envelope.generation_nonce,
            proof_valid,
        })
    }

    pub(crate) fn proof_valid(&self) -> bool {
        self.proof_valid
    }
}
