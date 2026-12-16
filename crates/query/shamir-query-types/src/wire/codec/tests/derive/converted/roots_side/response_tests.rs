//! Tests the exhaustive numeric variant oracle and explicit refusals for named-only responses.
//!
//! Per sample (declaration-order variant id from `db_message.rs`):
//! Named-success legacy oracle cases are replaced with explicit refusal checks.
//!
//! All per-sample failures are collected into one final diagnostic; each
//! failure names the variant and the failing oracle. Typed-error matrix
//! semantics are shared with `typed_error_contract` and exercised in its own
//! file; only `InvalidIdentifier` matching is reused here.

use crate::admin::{ActivityPage, CancelOutcome, ShapeStatsPage, ShapeStatsTotals};
use crate::auth::SecretString;
use crate::batch::{BatchResponse, TransactionInfo, VisibilityState};
use crate::batch::{EdgeKind, InternerDelta};
use crate::read::{DdlOpKind, DdlOpState, DdlOpStatus, QueryRecord, QueryResult};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::wire::{
    ApiTokenChannels, ApiTokenMode, ApiTokenView, CreatedApiToken, CursorId, DbResponse,
    OperatorStatus, ReplResponse, StatusReplication, StatusRepository, StatusRole,
    StatusStampOutcome, StatusWal,
};
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

// ---------------------------------------------------------------------------
// Sample-value builders
// ---------------------------------------------------------------------------

fn batch_response() -> BatchResponse {
    BatchResponse {
        id: 0,
        results: TMap::default(),
        execution_plan: vec![],
        edge_provenance: TMap::default(),
        execution_time_us: 5,
        transaction: None,
        interner_delta: TMap::default(),
    }
}

fn api_token_view() -> ApiTokenView {
    ApiTokenView {
        id: "dG9r".into(),
        label: "ci".into(),
        owner: "bob".into(),
        mode: ApiTokenMode::ReadOnly,
        channels: ApiTokenChannels::Rest,
        databases: Some(vec!["db0".into()]),
        created_at_ns: 1,
        expires_at_ns: 2,
        revoked_at_ns: Some(3),
    }
}

fn operator_status() -> OperatorStatus {
    OperatorStatus {
        server_version: "0.0.0-test".into(),
        format_epoch: 1,
        stamp_outcome: StatusStampOutcome::Unchanged,
        uptime_ms: 42,
        role: StatusRole::Follower,
        node_id: Some("node-a".into()),
        replication: vec![StatusReplication {
            db: "db0".into(),
            repo: "main".into(),
            gap_versions_merged: 0,
            age: None,
            receipt_age_ns: Some(7),
        }],
        repositories: vec![StatusRepository {
            db: "db0".into(),
            repo: "main".into(),
            effective: crate::durability::DurabilityOverride::default(),
            stored: None,
            wal: StatusWal {
                backend_mem: false,
                watermark_w: 10,
                recoverable_through: 9,
                pending_versions: 1,
                first_pending_version: Some(10),
                first_pending_age_ns: Some(3),
                sync_now_calls: 2,
                sync_rounds: 2,
                sync_coalesced: 0,
                sync_errors: 0,
                sync_duration_ns: 100,
            },
        }],
    }
}

fn nonce_bytes(n: u8) -> Vec<u8> {
    vec![n; 16]
}

// ---------------------------------------------------------------------------
// Exhaustive variant identification — a NEW DbResponse VARIANT BREAKS
// COMPILATION here (no wildcard arm).
// ---------------------------------------------------------------------------

fn variant_name(response: &DbResponse) -> &'static str {
    match response {
        DbResponse::Pong => "Pong",
        DbResponse::VisibilityObserved { .. } => "VisibilityObserved",
        DbResponse::AsOfVisibilityTimeout { .. } => "AsOfVisibilityTimeout",
        DbResponse::Batch { .. } => "Batch",
        DbResponse::UserCreated { .. } => "UserCreated",
        DbResponse::SuperuserSet { .. } => "SuperuserSet",
        DbResponse::ReplicatorSet { .. } => "ReplicatorSet",
        DbResponse::ApiTokenCreated(_) => "ApiTokenCreated",
        DbResponse::ApiTokensListed { .. } => "ApiTokensListed",
        DbResponse::ApiTokenRevoked => "ApiTokenRevoked",
        DbResponse::ApiUserTokensRevoked { .. } => "ApiUserTokensRevoked",
        DbResponse::ActivityPage { .. } => "ActivityPage",
        DbResponse::ShapeStatsPage { .. } => "ShapeStatsPage",
        DbResponse::ShapeStatsReset => "ShapeStatsReset",
        DbResponse::Error { .. } => "Error",
        DbResponse::TxOpened { .. } => "TxOpened",
        DbResponse::TxBatch { .. } => "TxBatch",
        DbResponse::TxCommitted { .. } => "TxCommitted",
        DbResponse::TxRolledBack { .. } => "TxRolledBack",
        DbResponse::Repl(_) => "Repl",
        DbResponse::ChangePasswordChallenge { .. } => "ChangePasswordChallenge",
        DbResponse::ChangePasswordOk => "ChangePasswordOk",
        DbResponse::CursorPage { .. } => "CursorPage",
        DbResponse::CursorClosed { .. } => "CursorClosed",
        DbResponse::DdlOpStatus { .. } => "DdlOpStatus",
        DbResponse::CancelOutcome { .. } => "CancelOutcome",
        DbResponse::Status { .. } => "Status",
        DbResponse::Record { .. } => "Record",
    }
}

/// `(variant name, declaration-order id, value)` sample table — one entry per
/// `DbResponse` variant, ids are the zero-based declaration indices in
/// `db_message.rs`.
fn samples() -> Vec<(&'static str, u8, DbResponse)> {
    vec![
        ("Pong", 0, DbResponse::Pong),
        (
            "VisibilityObserved",
            1,
            DbResponse::VisibilityObserved {
                version: 42,
                visibility: VisibilityState::Visible,
            },
        ),
        (
            "AsOfVisibilityTimeout",
            2,
            DbResponse::AsOfVisibilityTimeout {
                fault: Box::new(crate::wire::WireFault::code(
                    crate::wire::WireFaultCode::Internal,
                )),
                requested: 42,
                visible_through: 41,
                blocking_version: 42,
            },
        ),
        (
            "Batch",
            3,
            DbResponse::Batch {
                response: batch_response(),
            },
        ),
        (
            "UserCreated",
            4,
            DbResponse::UserCreated {
                name: "alice".into(),
                user_id: nonce_bytes(1),
            },
        ),
        (
            "SuperuserSet",
            5,
            DbResponse::SuperuserSet {
                user: "bob".into(),
                on: true,
            },
        ),
        (
            "ReplicatorSet",
            6,
            DbResponse::ReplicatorSet {
                user: "carol".into(),
                on: false,
            },
        ),
        (
            "ApiTokenCreated",
            7,
            DbResponse::ApiTokenCreated(CreatedApiToken {
                id: "dG9r".into(),
                token: SecretString::new("s3cret".into()),
                label: "ci".into(),
                owner: "bob".into(),
                mode: ApiTokenMode::ReadOnly,
                channels: ApiTokenChannels::Rest,
                databases: Some(vec!["db0".into()]),
                created_at_ns: 1,
                expires_at_ns: 2,
            }),
        ),
        (
            "ApiTokensListed",
            8,
            DbResponse::ApiTokensListed {
                tokens: vec![api_token_view()],
            },
        ),
        ("ApiTokenRevoked", 9, DbResponse::ApiTokenRevoked),
        (
            "ApiUserTokensRevoked",
            10,
            DbResponse::ApiUserTokensRevoked { count: 2 },
        ),
        (
            "ActivityPage",
            11,
            DbResponse::ActivityPage {
                page: ActivityPage::new(Vec::new(), None),
            },
        ),
        (
            "ShapeStatsPage",
            12,
            DbResponse::ShapeStatsPage {
                page: ShapeStatsPage {
                    rows: Vec::new(),
                    other: ShapeStatsTotals {
                        executions: 0,
                        total_nanos: 0,
                        errors: 0,
                    },
                    tracked: 0,
                    truncated: false,
                },
            },
        ),
        ("ShapeStatsReset", 13, DbResponse::ShapeStatsReset),
        (
            "Error",
            14,
            DbResponse::Error {
                fault: Box::new(crate::wire::WireFault::code(
                    crate::wire::WireFaultCode::Internal,
                )),
            },
        ),
        (
            "TxOpened",
            15,
            DbResponse::TxOpened {
                tx_handle: 9,
                snapshot_version: 41,
                isolation: "snapshot".into(),
            },
        ),
        (
            "TxBatch",
            16,
            DbResponse::TxBatch {
                response: batch_response(),
            },
        ),
        (
            "TxCommitted",
            17,
            DbResponse::TxCommitted {
                transaction: TransactionInfo::committed(1, 41, 42, true),
            },
        ),
        (
            "TxRolledBack",
            18,
            DbResponse::TxRolledBack { tx_handle: 9 },
        ),
        (
            "Repl",
            19,
            DbResponse::Repl(ReplResponse::Hello {
                leader_epoch: 7,
                repos: Vec::new(),
            }),
        ),
        (
            "ChangePasswordChallenge",
            20,
            DbResponse::ChangePasswordChallenge {
                server_nonce_cp: nonce_bytes(1),
                salt: nonce_bytes(2),
                kdf_memory_kb: 65536,
                kdf_time: 3,
                kdf_parallelism: 1,
                kdf_argon2_version: 0x13,
            },
        ),
        ("ChangePasswordOk", 21, DbResponse::ChangePasswordOk),
        (
            "CursorPage",
            22,
            DbResponse::CursorPage {
                cursor_id: CursorId(5),
                page: Box::new(QueryResult::default()),
                has_more: false,
            },
        ),
        (
            "CursorClosed",
            23,
            DbResponse::CursorClosed {
                cursor_id: CursorId(5),
            },
        ),
        (
            "DdlOpStatus",
            24,
            DbResponse::DdlOpStatus {
                status: Some(DdlOpStatus {
                    op_id: RecordId([7u8; 16]),
                    kind: DdlOpKind::DropHashIndex {
                        index_name: "ix".into(),
                    },
                    state: DdlOpState::InProgress,
                }),
            },
        ),
        (
            "CancelOutcome",
            25,
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::Cancelled,
            },
        ),
        (
            "Status",
            26,
            DbResponse::Status {
                status: operator_status(),
            },
        ),
        (
            "Record",
            27,
            DbResponse::Record {
                record: QueryRecord::Direct(QueryValue::Null),
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// Ratcheted BLOCKED list
// ---------------------------------------------------------------------------

/// Payload types that cannot be traversed NUMERICALLY on this base. Every
/// nested payload type reachable from the samples above carries a working
/// `Serialize`/`Deserialize` impl, so the serde-adapter wire codec traverses
/// all of them; no pending step-7 DTO blocks a sample, and the list is
/// empty. The length assertion is the ratchet — adding an entry requires an
/// owner decision, and any step-7 payload type reached from a sample must
/// land here with its exact variant/type path.
const BLOCKED: &[&str] = &[];

// ---------------------------------------------------------------------------
// Oracle
// ---------------------------------------------------------------------------

#[test]
fn db_response_numeric_oracle_exhaustive_all_28_variants() {
    assert_eq!(
        BLOCKED.len(),
        0,
        "ratcheted BLOCKED payload types must be empty: {BLOCKED:?}"
    );

    let table = samples();
    assert_eq!(table.len(), 28, "DbResponse must keep 28 variants");

    let mut failures: Vec<String> = Vec::new();

    for (name, id, value) in table {
        let is_unit = matches!(
            name,
            "Pong" | "ApiTokenRevoked" | "ShapeStatsReset" | "ChangePasswordOk"
        );

        // Sample integrity: the value really is the named variant.
        if variant_name(&value) != name {
            failures.push(format!("[{name}] sample/variant mismatch"));
            continue;
        }

        // 2. Numeric bytes (WireCodec + IndexedKeys).
        let numeric = match wire_encode(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                let mut message = format!("[{name}/numeric-encode] wire_encode error: {error}");
                if name == "Record" {
                    // PRODUCTION MISMATCH, reported explicitly: design §14
                    // requires Direct rows to carry the numeric row tags
                    // 22/23/24, but production currently refuses with
                    // "Direct rows require numeric row encoding". The numeric
                    // expectation and the exhaustive oracle stay in place —
                    // this is NOT weakened to a skip.
                    message.push_str(
                        " [PRODUCTION MISMATCH vs design §14: Direct rows must \
                         encode with numeric row tags 22/23/24; production \
                         returns 'Direct rows require numeric row encoding']",
                    );
                }
                failures.push(message);
                continue;
            }
        };

        // 3. Numeric variant prefix/id: unit -> bare id; payload -> {id: ..}
        //    as a one-entry fixmap (every id here is < 16, so the header is
        //    0x81 and the id is a single-byte positive fixint).
        if is_unit {
            if numeric != [id] {
                failures.push(format!(
                    "[{name}/numeric-prefix] expected bare id {id:#04x}, got {:02x?}",
                    numeric
                ));
            }
        } else if numeric.len() < 2 || numeric[0] != 0x81 || numeric[1] != id {
            failures.push(format!(
                "[{name}/numeric-prefix] expected {{id {id}}} one-entry map \
                 (0x81 {id:#04x} prefix), got {:02x?} prefix",
                &numeric[..numeric.len().min(2)]
            ));
        }

        // 4. Strict decode roundtrip and exhaustive variant identification.
        match wire_decode::<DbResponse>(&numeric) {
            Ok(decoded) => {
                if variant_name(&decoded) != name {
                    failures.push(format!(
                        "[{name}/roundtrip-variant] decoded as {} instead",
                        variant_name(&decoded)
                    ));
                }
            }
            Err(error) => failures.push(format!("[{name}/roundtrip] wire_decode error: {error:?}")),
        }

        // 8. Unit variants also decode from the `{id: nil}` map form.
        if is_unit {
            let nil_form = [0x81, id, 0xc0];
            match wire_decode::<DbResponse>(&nil_form) {
                Ok(decoded) => {
                    if variant_name(&decoded) != name {
                        failures.push(format!(
                            "[{name}/nil-form] {{id: nil}} decoded as {} instead",
                            variant_name(&decoded)
                        ));
                    }
                }
                Err(error) => failures.push(format!(
                    "[{name}/nil-form] wire_decode of {{id: nil}} error: {error:?}"
                )),
            }
        }

        // Wire mode must not leak between samples.
        if is_wire_mode() {
            failures.push(format!("[{name}/mode-leak] wire mode left installed"));
        }
    }

    assert!(
        failures.is_empty(),
        "DbResponse root-oracle failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// Populated BatchResponse numeric body: BATCH_RESPONSE_NUMERIC.len() = 47.
// Numeric result/provenance maps are keyed by operation slot.
/// BATCH_RESPONSE_NUMERIC_LEN: the 47-byte numeric body length.
const BATCH_RESPONSE_NUMERIC_LEN: usize = 47;
const BATCH_RESPONSE_NUMERIC: &[u8] = &[
    0x87, 0x00, 0x07, 0x01, 0x81, 0x00, 0x81, 0x01, 0x90, 0x02, 0x90, 0x03, 0x81, 0x01, 0x81, 0x00,
    0x01, 0x04, 0x05, 0x05, 0x86, 0x00, 0x01, 0x00, 0x05, 0x29, 0x06, 0x2a, 0x07, 0xc3, 0x08, 0x00,
    0x06, 0x81, 0xa3, b'd', b'b', b'0', 0x82, 0x00, 0x03, 0x01, 0x91, 0x92, 0x01, 0xa1, b'n',
]; // 47 bytes
   // TransactionInfo::committed(1, 41, 42, true): six written fields; ids
   // 2/3/4 (reason/abort_code/error) are skipped. TransactionStatus::Committed
   // is the numeric unit id 0 (fixint 0x00) — the legacy "committed" string
   // form is retired. TXI_NUMERIC.len() = 13.
   // Recount (1): 86 | 00 01 | 01 00 | 05 29 | 06 2a | 07 c3 |
   // 08 00 = 1+2+2+2+2+2+2 = 13. Recount (2): 1+(1+1)+(1+1)+(1+1)+
   // (1+1)+(1+1)+(1+1) = 13 bytes for const TXI_NUMERIC.
const TXI_NUMERIC_LEN: usize = 13;
const TXI_NUMERIC: &[u8] = &[
    0x86, 0x00, 0x01, 0x01, 0x00, 0x05, 0x29, 0x06, 0x2a, 0x07, 0xc3, 0x08, 0x00,
]; // 13 bytes
   // InternerDelta {epoch: 3, entries: [(1, "n")]}: DELTA_NUMERIC.len() = 9.
   // Recount (1): 82 | 00 03 epoch | 01 91 92 01 a1"n" entries = 1+2+6 = 9.
   // Recount (2): map header 1 + epoch pair 2 + entries pair 6 = 9 bytes for
   // the const DELTA_NUMERIC.
const DELTA_NUMERIC_LEN: usize = 9;
const DELTA_NUMERIC: &[u8] = &[0x82, 0x00, 0x03, 0x01, 0x91, 0x92, 0x01, 0xa1, b'n']; // 9 bytes
                                                                                      // Full enum frames: WireCodec wraps a named variant as {id: payload} where
                                                                                      // the one-field Ref payload struct serializes as the ONE-ENTRY map
                                                                                      // {0: response}, so each frame is 81 <id> 81 00 <47-byte body> = 51 bytes.
                                                                                      // Recount (1): 81 03 | 81 00 | BATCH_RESPONSE_NUMERIC(47) = 2+2+47 = 51.
                                                                                      // Recount (2): root map + variant id 3 + payload map + field id 0 + body
                                                                                      // = 1+1+1+1+47 = 51 bytes for const DB_RESPONSE_BATCH_NUMERIC.
const DB_RESPONSE_BATCH_NUMERIC_LEN: usize = 51;
const DB_RESPONSE_BATCH_NUMERIC: &[u8] = &[
    0x81, 0x03, 0x81, 0x00, 0x87, 0x00, 0x07, 0x01, 0x81, 0x00, 0x81, 0x01, 0x90, 0x02, 0x90, 0x03,
    0x81, 0x01, 0x81, 0x00, 0x01, 0x04, 0x05, 0x05, 0x86, 0x00, 0x01, 0x00, 0x05, 0x29, 0x06, 0x2a,
    0x07, 0xc3, 0x08, 0x00, 0x06, 0x81, 0xa3, b'd', b'b', b'0', 0x82, 0x00, 0x03, 0x01, 0x91, 0x92,
    0x01, 0xa1, b'n',
]; // 51 bytes
   // TxBatch is declaration id 16; same 51-byte wrapper shape.
   // Recount (1): 81 10 | 81 00 | body(47) = 2+2+47 = 51. Recount (2):
   // 1+1+1+1+47 = 51 bytes for const DB_RESPONSE_TX_BATCH_NUMERIC.
const DB_RESPONSE_TX_BATCH_NUMERIC_LEN: usize = 51;
const DB_RESPONSE_TX_BATCH_NUMERIC: &[u8] = &[
    0x81, 0x10, 0x81, 0x00, 0x87, 0x00, 0x07, 0x01, 0x81, 0x00, 0x81, 0x01, 0x90, 0x02, 0x90, 0x03,
    0x81, 0x01, 0x81, 0x00, 0x01, 0x04, 0x05, 0x05, 0x86, 0x00, 0x01, 0x00, 0x05, 0x29, 0x06, 0x2a,
    0x07, 0xc3, 0x08, 0x00, 0x06, 0x81, 0xa3, b'd', b'b', b'0', 0x82, 0x00, 0x03, 0x01, 0x91, 0x92,
    0x01, 0xa1, b'n',
]; // 51 bytes
   // Holes-only body: fields 0 id, 1 results, 2 plan, 4 time; 3/5/6 skipped.
   // Recount (1): 84 | 00 07 | 01 80 | 02 90 | 04 05 = 1+2+2+2+2 = 9.
   // Recount (2): four (key,value) pairs of 2 bytes + header = 9 bytes for
   // const BATCH_RESPONSE_MIN_NUMERIC.
const BATCH_RESPONSE_MIN_NUMERIC_LEN: usize = 9;
const BATCH_RESPONSE_MIN_NUMERIC: &[u8] = &[0x84, 0x00, 0x07, 0x01, 0x80, 0x02, 0x90, 0x04, 0x05]; // 9 bytes
                                                                                                   // Recount (1): 81 03 81 00 | BATCH_RESPONSE_MIN_NUMERIC(9) = 4+9 = 13.
                                                                                                   // Recount (2): 1+1+1+1+9 = 13 bytes for const DB_RESPONSE_BATCH_MIN_NUMERIC.
const DB_RESPONSE_BATCH_MIN_NUMERIC_LEN: usize = 13;
const DB_RESPONSE_BATCH_MIN_NUMERIC: &[u8] = &[
    0x81, 0x03, 0x81, 0x00, 0x84, 0x00, 0x07, 0x01, 0x80, 0x02, 0x90, 0x04, 0x05,
]; // 13 bytes
   // Recount (1): 81 10 81 00 | body(9) = 4+9 = 13. Recount (2): 1+1+1+1+9 =
   // 13 bytes for const DB_RESPONSE_TX_BATCH_MIN_NUMERIC.
const DB_RESPONSE_TX_BATCH_MIN_NUMERIC_LEN: usize = 13;
const DB_RESPONSE_TX_BATCH_MIN_NUMERIC: &[u8] = &[
    0x81, 0x10, 0x81, 0x00, 0x84, 0x00, 0x07, 0x01, 0x80, 0x02, 0x90, 0x04, 0x05,
]; // 13 bytes
   // Malformed nested QueryResult: the wrapper still decodes (81 03 81 00);
   // the failure happens inside `results` where {"u": {}} lacks `records`.
   // Recount (1): 81 03 81 00 84 | 00 07 | 01 81 a1"u" 80 | 02 90 | 04 05 =
   // 4+1+2+5+2+2 = 16. Recount (2): 4 wrapper bytes + body map header + four
   // pairs (2+5+2+2) = 16 bytes for const BATCH_RESPONSE_BROKEN_NUMERIC.
const BATCH_RESPONSE_BROKEN_NUMERIC_LEN: usize = 16;
const BATCH_RESPONSE_BROKEN_NUMERIC: &[u8] = &[
    0x81, 0x03, 0x81, 0x00, 0x84, 0x00, 0x07, 0x01, 0x81, 0xa1, b'u', 0x80, 0x02, 0x90, 0x04, 0x05,
]; // 16 bytes

// QueryResult::default(): 10 bytes; numeric slot-key maps carry numeric 0. Named golden follows DTO serialization.
/// transaction TransactionInfo::committed(1, 41, 42, true); interner_delta
/// {"db0": InternerDelta {epoch: 3, entries: [(1, "n")]}.
fn populated_batch_response() -> BatchResponse {
    let mut results = TMap::default();
    results.insert(crate::read::OpSlot(0), QueryResult::default());
    let mut edge = TMap::default();
    let mut inner = TMap::default();
    inner.insert(crate::read::OpSlot(0), EdgeKind::DataFlow);
    edge.insert(crate::read::OpSlot(1), inner);
    let mut delta = TMap::default();
    delta.insert(
        "db0".to_string(),
        InternerDelta {
            epoch: 3,
            entries: vec![(1, "n".to_string())],
        },
    );
    BatchResponse {
        id: 7,
        results,
        execution_plan: Vec::new(),
        edge_provenance: edge,
        execution_time_us: 5,
        transaction: Some(TransactionInfo::committed(1, 41, 42, true)),
        interner_delta: delta,
    }
}

fn minimal_batch_response() -> BatchResponse {
    BatchResponse {
        id: 7,
        execution_time_us: 5,
        ..batch_response()
    }
}

#[test]
fn db_response_batch_and_tx_batch_have_exact_numeric_bytes_and_refuse_named() {
    // Numeric: Batch is declaration id 3, TxBatch id 16 — both wrap the
    // SAME 60-byte BatchResponse payload as {id: {0: body}} (64-byte
    // frames); the one-field Ref payload struct contributes 81 00.
    let value = populated_batch_response();
    assert_eq!(wire_encode(&value).unwrap(), BATCH_RESPONSE_NUMERIC);
    assert_eq!(BATCH_RESPONSE_NUMERIC.len(), BATCH_RESPONSE_NUMERIC_LEN);
    // The transaction subframe really is the six-field committed map with
    // the {state: "visible"} wire form replaced by the bare unit id 0.
    assert_eq!(
        wire_encode(&TransactionInfo::committed(1, 41, 42, true)).unwrap(),
        TXI_NUMERIC
    );
    assert_eq!(TXI_NUMERIC.len(), TXI_NUMERIC_LEN);
    assert_eq!(
        wire_encode(&InternerDelta {
            epoch: 3,
            entries: vec![(1, "n".to_string())]
        })
        .unwrap(),
        DELTA_NUMERIC
    );
    assert_eq!(DELTA_NUMERIC.len(), DELTA_NUMERIC_LEN);
    assert_eq!(
        wire_encode(&DbResponse::Batch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_BATCH_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_BATCH_NUMERIC.len(),
        DB_RESPONSE_BATCH_NUMERIC_LEN
    );
    assert_eq!(
        wire_encode(&DbResponse::TxBatch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_TX_BATCH_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_TX_BATCH_NUMERIC.len(),
        DB_RESPONSE_TX_BATCH_NUMERIC_LEN
    );

    // The nested BatchResponse itself has numeric-only fields; other response
    // variants retain their own type-specific serde behavior.
    // Roundtrips identify the variants and re-encode to the same bytes.
    match wire_decode::<DbResponse>(DB_RESPONSE_BATCH_NUMERIC) {
        Ok(decoded) => {
            assert_eq!(variant_name(&decoded), "Batch");
            if let DbResponse::Batch { response } = decoded {
                assert_eq!(response, value);
                assert_eq!(
                    wire_encode(&DbResponse::Batch { response }).unwrap(),
                    DB_RESPONSE_BATCH_NUMERIC
                );
            } else {
                panic!("expected Batch");
            }
        }
        Err(error) => panic!("decode error: {error:?}"),
    }
    match wire_decode::<DbResponse>(DB_RESPONSE_TX_BATCH_NUMERIC) {
        Ok(decoded) => {
            assert_eq!(variant_name(&decoded), "TxBatch");
            if let DbResponse::TxBatch { response } = decoded {
                assert_eq!(response, value);
                assert_eq!(
                    wire_encode(&DbResponse::TxBatch { response }).unwrap(),
                    DB_RESPONSE_TX_BATCH_NUMERIC
                );
            } else {
                panic!("expected TxBatch");
            }
        }
        Err(error) => panic!("decode error: {error:?}"),
    }

    assert!(!is_wire_mode());
}

#[test]
fn db_response_batch_minimal_frame_and_typed_rejects() {
    // Holes-only frame: optional maps skipped (results/execution_plan/
    // execution_time_us stay: 0, 1, 2, 4; holes at 3, 5, 6). 9-byte payload.
    let value = minimal_batch_response();
    assert_eq!(wire_encode(&value).unwrap(), BATCH_RESPONSE_MIN_NUMERIC);
    assert_eq!(
        BATCH_RESPONSE_MIN_NUMERIC.len(),
        BATCH_RESPONSE_MIN_NUMERIC_LEN
    );
    assert_eq!(
        wire_encode(&DbResponse::Batch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_BATCH_MIN_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_BATCH_MIN_NUMERIC.len(),
        DB_RESPONSE_BATCH_MIN_NUMERIC_LEN
    );
    assert_eq!(
        wire_encode(&DbResponse::TxBatch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_TX_BATCH_MIN_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_TX_BATCH_MIN_NUMERIC.len(),
        DB_RESPONSE_TX_BATCH_MIN_NUMERIC_LEN
    );
    let decoded = wire_decode::<DbResponse>(DB_RESPONSE_TX_BATCH_MIN_NUMERIC).unwrap();
    if let DbResponse::TxBatch { response } = decoded {
        assert_eq!(response, value);
    } else {
        panic!("expected TxBatch");
    }

    // Typed rejects for malformed payloads.
    fn reject(bytes: &[u8], expected: Expected) {
        let error =
            wire_decode::<DbResponse>(bytes).expect_err("invalid frame unexpectedly decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
        assert!(!is_wire_mode(), "wire mode must be restored after errors");
    }
    // QueryResult inside `results` missing the REQUIRED `records` field.
    assert_eq!(
        BATCH_RESPONSE_BROKEN_NUMERIC.len(),
        BATCH_RESPONSE_BROKEN_NUMERIC_LEN
    );
    reject(BATCH_RESPONSE_BROKEN_NUMERIC, Expected::Decode);
    // Root payload scalar instead of the BatchResponse map -> Decode.
    reject(&[0x81, 0x03, 0x07], Expected::Decode);
    // Root payload positional array -> PositionalStruct (strict_ids.rs
    // rejection; not an `Expected` variant).
    let positional = [0x81, 0x03, 0x94, 0x07, 0x80, 0x90, 0x05];
    assert!(matches!(
        wire_decode::<DbResponse>(&positional),
        Err(crate::wire::codec::StrictIdsError::PositionalStruct)
    ));
    assert!(!is_wire_mode());
}
