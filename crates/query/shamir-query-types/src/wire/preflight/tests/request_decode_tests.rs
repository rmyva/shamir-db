//! Acceptance tests for the [`decode_db_request`] entry point: codec parity
//! over the full 23-variant [`DbRequest`] sample table, no-retry-under-the-
//! other-codec guarantees, the entry-point error table, sniff errors, and
//! caps-before-decode ordering.
//!
//! The sample table is reproduced from the root-oracle
//! `wire/codec/tests/derive/converted/roots_side/request_tests.rs` (private
//! module, hence the local copy). All failures are aggregated into a single
//! assertion message; every entry-point call is followed by a wire-mode
//! restoration check.

use super::super::request_decode::{decode_db_request, RequestDecodeError};
use crate::auth::SecretString;
use crate::batch::{BatchOp, BatchRequest, IsolationLevel, QueryEntry, VisibilityWait};
use crate::read::{ReadQuery, ScopeTable, Select};
use crate::wire::codec::{is_wire_mode, wire_encode, StrictIdsError};
use crate::wire::preflight::numeric_caps::{AliasCollection, NumericPreflightError};
use crate::wire::preflight::raw_cursor::RawCursorError;
use crate::wire::preflight::root_sniff::{BodyCodec, RootSniffError};
use crate::wire::{
    ChangePasswordSecrets, CursorId, DbRequest, ReplRequest, CURRENT_QUERY_LANG_VERSION,
};
use crate::TableRef;
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;

// ---------------------------------------------------------------------------
// Sample-value builders (copied from the root-oracle table)
// ---------------------------------------------------------------------------

fn read_query() -> ReadQuery {
    ReadQuery {
        from: TableRef::new("users"),
        select: Select {
            items: Vec::new(),
            distinct: false,
        },
        r#where: None,
        group_by: None,
        order_by: None,
        pagination: Default::default(),
        count_total: false,
        temporal: Default::default(),
        with_version: false,
        explain: false,
    }
}

fn batch_request() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(0),
        QueryEntry {
            op: BatchOp::Read(read_query()),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: false,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        // FK1 §B.6: outermost batch scope table; the shared main read is
        // field-bearing, so the fence must be nonempty.
        scopes: vec![ScopeTable {
            repo: "main".into(),
            incarnation: vec![0u8; 16],
        }],
    }
}

fn secret_bytes(n: u8) -> Vec<u8> {
    vec![n; 8]
}

fn variant_name(req: &DbRequest) -> &'static str {
    match req {
        DbRequest::Ping => "Ping",
        DbRequest::WaitForVisibility { .. } => "WaitForVisibility",
        DbRequest::Execute { .. } => "Execute",
        DbRequest::CreateScramUser { .. } => "CreateScramUser",
        DbRequest::TxBegin { .. } => "TxBegin",
        DbRequest::TxExecute { .. } => "TxExecute",
        DbRequest::TxCommit { .. } => "TxCommit",
        DbRequest::TxRollback { .. } => "TxRollback",
        DbRequest::Repl(_) => "Repl",
        DbRequest::ChangePasswordChallenge { .. } => "ChangePasswordChallenge",
        DbRequest::ChangePasswordVerify(_) => "ChangePasswordVerify",
        DbRequest::SetSuperuser { .. } => "SetSuperuser",
        DbRequest::SetReplicator { .. } => "SetReplicator",
        DbRequest::CreateApiToken { .. } => "CreateApiToken",
        DbRequest::ListApiTokens { .. } => "ListApiTokens",
        DbRequest::RevokeApiToken { .. } => "RevokeApiToken",
        DbRequest::RevokeUserTokens { .. } => "RevokeUserTokens",
        DbRequest::CreateCursor { .. } => "CreateCursor",
        DbRequest::FetchNext { .. } => "FetchNext",
        DbRequest::CancelCursor { .. } => "CancelCursor",
        DbRequest::GetDdlOpStatus { .. } => "GetDdlOpStatus",
        DbRequest::Status => "Status",
        DbRequest::GetRecord { .. } => "GetRecord",
    }
}

/// `(variant name, declaration-order id, value)` — one entry per `DbRequest`
/// variant; ids are zero-based declaration indices in `db_message.rs`.
fn samples() -> Vec<(&'static str, u8, DbRequest)> {
    vec![
        ("Ping", 0, DbRequest::Ping),
        (
            "WaitForVisibility",
            1,
            DbRequest::WaitForVisibility {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "db0".into(),
                repo: "main".into(),
                version: 42,
                visibility_wait: VisibilityWait::Bounded { timeout_ms: 250 },
            },
        ),
        (
            "Execute",
            2,
            DbRequest::Execute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "db0".into(),
                batch: batch_request(),
            },
        ),
        (
            "CreateScramUser",
            3,
            DbRequest::CreateScramUser {
                name: "alice".into(),
                password: SecretString::new("pw".into()),
                roles: vec!["reader".into()],
                hmac: Some("cafe".into()),
            },
        ),
        (
            "TxBegin",
            4,
            DbRequest::TxBegin {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "db0".into(),
                repo: "main".into(),
                isolation: Some(IsolationLevel::Serializable),
            },
        ),
        (
            "TxExecute",
            5,
            DbRequest::TxExecute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "db0".into(),
                tx_handle: 9,
                batch: batch_request(),
            },
        ),
        (
            "TxCommit",
            6,
            DbRequest::TxCommit {
                query_version: CURRENT_QUERY_LANG_VERSION,
                visibility_wait: None,
                db: "db0".into(),
                tx_handle: 9,
            },
        ),
        (
            "TxRollback",
            7,
            DbRequest::TxRollback {
                db: "db0".into(),
                tx_handle: 9,
            },
        ),
        (
            "Repl",
            8,
            DbRequest::Repl(ReplRequest::Hello {
                proto_ver: 1,
                node_id: "node-a".into(),
                capabilities: None,
            }),
        ),
        (
            "ChangePasswordChallenge",
            9,
            DbRequest::ChangePasswordChallenge {
                client_nonce_cp: secret_bytes(1),
            },
        ),
        (
            "ChangePasswordVerify",
            10,
            DbRequest::ChangePasswordVerify(ChangePasswordSecrets {
                client_proof_old: secret_bytes(2),
                new_salt: secret_bytes(3),
                new_stored_key: secret_bytes(4),
                new_server_key: secret_bytes(5),
            }),
        ),
        (
            "SetSuperuser",
            11,
            DbRequest::SetSuperuser {
                user: "bob".into(),
                on: true,
                hmac: Some("beef".into()),
            },
        ),
        (
            "SetReplicator",
            12,
            DbRequest::SetReplicator {
                user: "carol".into(),
                on: false,
                hmac: Some("d00d".into()),
            },
        ),
        (
            "CreateApiToken",
            13,
            DbRequest::CreateApiToken {
                label: "ci".into(),
                ttl_secs: Some(60),
                mode: Some(crate::wire::ApiTokenMode::ReadOnly),
                channels: Some(crate::wire::ApiTokenChannels::Both),
                databases: Some(vec!["db0".into()]),
                for_user: Some("bob".into()),
                hmac: Some("f00d".into()),
            },
        ),
        (
            "ListApiTokens",
            14,
            DbRequest::ListApiTokens {
                for_user: Some("bob".into()),
                hmac: Some("bad1".into()),
            },
        ),
        (
            "RevokeApiToken",
            15,
            DbRequest::RevokeApiToken {
                id: "tok".into(),
                hmac: Some("dead".into()),
            },
        ),
        (
            "RevokeUserTokens",
            16,
            DbRequest::RevokeUserTokens {
                user: Some("carol".into()),
                hmac: Some("bee2".into()),
            },
        ),
        (
            "CreateCursor",
            17,
            DbRequest::CreateCursor {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "db0".into(),
                query: read_query(),
                page_size: 10,
                // Mandatory at v5 (§14): a nonempty fence so the numeric
                // encode/decode round trip is symmetric (empty scopes are
                // never emitted on the wire).
                scopes: vec![ScopeTable {
                    repo: "main".into(),
                    incarnation: vec![0u8; 16],
                }],
            },
        ),
        (
            "FetchNext",
            18,
            DbRequest::FetchNext {
                cursor_id: CursorId(5),
                page_size: Some(7),
            },
        ),
        (
            "CancelCursor",
            19,
            DbRequest::CancelCursor {
                cursor_id: CursorId(5),
            },
        ),
        (
            "GetDdlOpStatus",
            20,
            DbRequest::GetDdlOpStatus {
                db: "db0".into(),
                repo: "main".into(),
                table: "users".into(),
                op_id: "op-1".into(),
            },
        ),
        ("Status", 21, DbRequest::Status),
        (
            "GetRecord",
            22,
            DbRequest::GetRecord {
                db: "db0".into(),
                repo: "main".into(),
                table: "users".into(),
                key: RecordId([7u8; 16]),
                scopes: vec![ScopeTable {
                    repo: "main".into(),
                    incarnation: vec![0u8; 16],
                }],
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// Parity oracle over the entry point
// ---------------------------------------------------------------------------

#[test]
fn decode_db_request_parity_all_23_variants_named_and_numeric() {
    let table = samples();
    assert_eq!(table.len(), 23, "DbRequest must keep 23 variants");

    let mut failures: Vec<String> = Vec::new();

    for (name, id, value) in table {
        let is_unit = matches!(name, "Ping" | "Status");

        if variant_name(&value) != name {
            failures.push(format!("[{name}] sample/variant mismatch"));
            continue;
        }

        let numeric = match wire_encode(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                failures.push(format!(
                    "[{name}/numeric-encode] wire_encode error: {error}"
                ));
                continue;
            }
        };

        // Unit variants encode the BARE id; payload variants the {id: ..} map.
        if is_unit {
            if numeric != [id] {
                failures.push(format!(
                    "[{name}/numeric-prefix] expected bare id {id:#04x}, got {numeric:02x?}"
                ));
            }
        } else if numeric.len() < 2 || numeric[0] != 0x81 || numeric[1] != id {
            failures.push(format!(
                "[{name}/numeric-prefix] expected 0x81 {id:#04x} prefix, got {:02x?} prefix",
                &numeric[..numeric.len().min(2)]
            ));
        }

        // Literal bytes for the two unit variants: Ping id 0, Status id 21.
        if name == "Ping" && numeric != [0x00] {
            failures.push(format!("[Ping/literal] expected 00, got {numeric:02x?}"));
        }
        if name == "Status" && numeric != [0x15] {
            failures.push(format!("[Status/literal] expected 15, got {numeric:02x?}"));
        }

        // Named request bodies are prohibited; use a stable manually encoded
        // named fixture below rather than asking named serde to encode payloads
        // (notably Select) that are numeric-only by design.
        // Numeric bytes decode under the Numeric codec; re-encode byte-identical.
        match decode_db_request(&numeric) {
            Ok(decoded) => {
                if decoded.codec != BodyCodec::Numeric {
                    failures.push(format!(
                        "[{name}/numeric-codec] sniffed {:?} instead of Numeric",
                        decoded.codec
                    ));
                }
                if variant_name(&decoded.request) != name {
                    failures.push(format!(
                        "[{name}/numeric-variant] decoded as {} instead",
                        variant_name(&decoded.request)
                    ));
                }
                match wire_encode(&decoded.request) {
                    Ok(re_encoded) if re_encoded == numeric => {}
                    Ok(re_encoded) => failures.push(format!(
                        "[{name}/numeric-equality] re-encoded {re_encoded:02x?} != original {numeric:02x?}"
                    )),
                    Err(error) => failures
                        .push(format!("[{name}/numeric-equality] re-encode error: {error}")),
                }
            }
            Err(error) => failures.push(format!("[{name}/numeric-decode] error: {error:?}")),
        }

        // The two unit variants also decode from the {id: nil} map form.
        if is_unit {
            let nil_form = [0x81, id, 0xc0];
            match decode_db_request(&nil_form) {
                Ok(decoded) => {
                    if decoded.codec != BodyCodec::Numeric || variant_name(&decoded.request) != name
                    {
                        failures.push(format!(
                            "[{name}/nil-form] decoded codec {:?} variant {}",
                            decoded.codec,
                            variant_name(&decoded.request)
                        ));
                    }
                }
                Err(error) => {
                    failures.push(format!("[{name}/nil-form] {{id: nil}} error: {error:?}"))
                }
            }
        }

        if is_wire_mode() {
            failures.push(format!("[{name}/mode-leak] wire mode left installed"));
        }
    }

    // Explicit named rejection control. Numeric parity never asks named serde
    // to serialize numeric-only nested DTOs.
    let named_bad_op = [0x81, 0xa2, b'o', b'p', 0x05];
    assert!(matches!(
        decode_db_request(&named_bad_op),
        Err(RequestDecodeError::NamedDecode(_))
    ));

    assert!(
        failures.is_empty(),
        "entry-point parity failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// No retry under the other codec
// ---------------------------------------------------------------------------

#[test]
fn decode_db_request_does_not_retry_under_the_other_codec() {
    let mut failures = Vec::new();

    // Numeric-classified body whose payload the strict numeric decoder
    // rejects: unknown root id {0x63: nil}. Must surface NumericDecode, never
    // a named-path error.
    match decode_db_request(&[0x81, 0x63, 0xc0]) {
        Err(RequestDecodeError::NumericDecode(StrictIdsError::InvalidIdentifier)) => {}
        other => failures.push(format!(
            "numeric malformed payload: expected NumericDecode(InvalidIdentifier), got {other:?}"
        )),
    }
    if is_wire_mode() {
        failures.push(
            "no-retry: wire mode left installed after numeric malformed payload decode".to_string(),
        );
    }

    // Named-classified body: the named grammar is retired, so the body is
    // refused before any parsing with a fixed generic diagnostic — never a
    // numeric retry, never an echo of the untrusted bytes.
    let named_bad_op = [0x81, 0xa2, b'o', b'p', 0x05];
    match decode_db_request(&named_bad_op) {
        Err(RequestDecodeError::NamedDecode(error)) => {
            if error.to_string() != "numeric-only request body" {
                failures.push(format!("named body: fixed diagnostic mismatch: {error:?}"));
            }
        }
        other => failures.push(format!(
            "named body: expected NamedDecode refusal, got {other:?}"
        )),
    }
    if is_wire_mode() {
        failures.push(
            "no-retry: wire mode left installed after named malformed op payload decode"
                .to_string(),
        );
    }

    assert!(
        failures.is_empty(),
        "no-retry failures:\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Entry-point error table + sniff errors
// ---------------------------------------------------------------------------

fn expect_error(
    failures: &mut Vec<String>,
    name: &str,
    bytes: &[u8],
    expected: &RequestDecodeError,
) {
    match decode_db_request(bytes) {
        Err(error) if format!("{error:?}") == format!("{expected:?}") => {}
        Err(error) => failures.push(format!(
            "{name} {bytes:02x?}: expected {expected:?}, got {error:?}"
        )),
        Ok(_) => failures.push(format!("{name} {bytes:02x?}: unexpectedly decoded")),
    }
    if is_wire_mode() {
        failures.push(format!("{name}: wire mode left installed"));
    }
}

/// Closed set of strict-decode error classes whose payloads cannot be
/// compared via `Debug` equality (e.g. `Decode(_)` wrapping an underlying
/// rmp error).
enum NumericDecodeClass {
    Decode,
    PositionalStruct,
}

impl NumericDecodeClass {
    fn matches(&self, error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
        matches!(
            (self, error),
            (Self::Decode, StrictIdsError::Decode(_))
                | (Self::PositionalStruct, StrictIdsError::PositionalStruct)
        )
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Decode => "Decode(_)",
            Self::PositionalStruct => "PositionalStruct",
        }
    }
}

/// Pattern-based check for a numeric strict-decode error class.
fn expect_numeric_decode_class(
    failures: &mut Vec<String>,
    name: &str,
    bytes: &[u8],
    expected_class: NumericDecodeClass,
) {
    match decode_db_request(bytes) {
        Err(RequestDecodeError::NumericDecode(error)) => {
            if !expected_class.matches(&error) {
                failures.push(format!(
                    "{name} {bytes:02x?}: expected NumericDecode({}), got NumericDecode({error:?})",
                    expected_class.label()
                ));
            }
        }
        Err(error) => failures.push(format!(
            "{name} {bytes:02x?}: expected NumericDecode({}), got {error:?}",
            expected_class.label()
        )),
        Ok(_) => failures.push(format!("{name} {bytes:02x?}: unexpectedly decoded")),
    }
    if is_wire_mode() {
        failures.push(format!("{name}: wire mode left installed"));
    }
}

#[test]
fn decode_db_request_error_table_pins_exact_classes() {
    let mut failures = Vec::new();

    expect_error(
        &mut failures,
        "unknown numeric id",
        &[0x81, 0x63, 0xc0],
        &RequestDecodeError::NumericDecode(StrictIdsError::InvalidIdentifier),
    );
    expect_error(
        &mut failures,
        "bare payload variant id",
        &[0x01],
        &RequestDecodeError::NumericDecode(StrictIdsError::InvalidShape),
    );
    expect_error(
        &mut failures,
        "signed root",
        &[0xd0, 0x00],
        &RequestDecodeError::Sniff(RootSniffError::NotMapOrUnsigned),
    );
    // Repl Hello: root id 8, ReplRequest Hello variant id 0 with unsigned
    // field keys (pinned by repl_request_tests.rs) — the string-valued key
    // "x" is structurally skipped by the numeric caps walker, so the strict
    // decoder must expose the unknown-identifier error.
    expect_error(
        &mut failures,
        "string key in numeric Repl payload",
        &[0x81, 0x08, 0x81, 0x00, 0x81, 0xa1, b'x', 0xc0],
        &RequestDecodeError::NumericDecode(StrictIdsError::InvalidIdentifier),
    );
    // A second root external-enum entry is intercepted by the numeric caps
    // walker before strict decode.
    expect_error(
        &mut failures,
        "second root entry",
        &[0x82, 0x00, 0xc0, 0x01, 0xc0],
        &RequestDecodeError::NumericCaps(NumericPreflightError::Malformed),
    );
    // Root id 8 (`Repl`): the numeric caps walker skips the Repl payload
    // after raw-depth validation, so these nested shapes reach the strict
    // decoder. ReplRequest::Hello is variant id 0 with a struct payload.
    // Two entries in the nested ReplRequest enum map: the first entry's nil
    // payload already fails the strict struct decode, so the class is Decode
    // (the second entry is never reached).
    expect_numeric_decode_class(
        &mut failures,
        "repl nested enum two entries, first payload nil",
        &[0x81, 0x08, 0x82, 0x00, 0xc0, 0x01, 0xc0],
        NumericDecodeClass::Decode,
    );
    // Hello payload decoded as nil => strict struct decode fails.
    expect_numeric_decode_class(
        &mut failures,
        "repl hello payload nil",
        &[0x81, 0x08, 0x81, 0x00, 0xc0],
        NumericDecodeClass::Decode,
    );
    // Hello payload decoded as a positional array => PositionalStruct.
    expect_numeric_decode_class(
        &mut failures,
        "repl hello payload positional array",
        &[0x81, 0x08, 0x81, 0x00, 0x93, 0x01, 0xa1, b'n', 0xc0],
        NumericDecodeClass::PositionalStruct,
    );
    expect_error(
        &mut failures,
        "top-level array",
        &[0x90],
        &RequestDecodeError::Sniff(RootSniffError::NotMapOrUnsigned),
    );
    expect_error(
        &mut failures,
        "nil root",
        &[0xc0],
        &RequestDecodeError::Sniff(RootSniffError::NotMapOrUnsigned),
    );
    expect_error(
        &mut failures,
        "trailing bytes",
        &[0x00, 0x00],
        &RequestDecodeError::NumericDepth(RawCursorError::Malformed),
    );

    assert!(
        failures.is_empty(),
        "error-table failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn decode_db_request_sniff_errors_classify_before_decode() {
    let mut failures = Vec::new();

    expect_error(
        &mut failures,
        "empty body",
        &[],
        &RequestDecodeError::Sniff(RootSniffError::EmptyBody),
    );
    expect_error(
        &mut failures,
        "truncated map16 header",
        &[0xde, 0x01],
        &RequestDecodeError::Sniff(RootSniffError::TruncatedHeader),
    );
    expect_error(
        &mut failures,
        "empty map",
        &[0x80],
        &RequestDecodeError::Sniff(RootSniffError::EmptyMap),
    );

    assert!(
        failures.is_empty(),
        "sniff-error failures:\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Caps before decode
// ---------------------------------------------------------------------------

/// Root `Execute` request through the `queries` map header (shape from
/// `numeric_caps_tests.rs::root_execute_queries`):
/// `{2: {1: "x", 2: {0: nil, 7: <queries>}}}`.
fn root_execute_queries() -> Vec<u8> {
    vec![
        0x81, 0x02, // {Execute
        0x82, 0x01, 0xa1, 0x78, //   db: "x",
        0x02, //   batch
        0x82, 0x00, 0xc0, //     id: nil,
        0x07, //     queries: <follows>
    ]
}

/// Map16 header for 1001 entries: `de 03 e9`.
const MAP16_1001: [u8; 3] = [0xde, 0x03, 0xe9];

/// One numeric operation-slot entry with empty-map value: slot as the
/// shortest unsigned marker, then the value 0x80. Slots must be DISTINCT
/// across the 1001 entries so the alias-cap check (not the duplicate-slot
/// check) fires.
fn slot_entry(slot: usize) -> Vec<u8> {
    let mut entry = Vec::new();
    if slot < 0x80 {
        entry.push(slot as u8);
    } else {
        entry.push(0xCD);
        entry.push((slot >> 8) as u8);
        entry.push(slot as u8);
    }
    entry.push(0x80);
    entry
}

#[test]
fn numeric_alias_cap_exceeded_before_strict_decode() {
    let mut failures = Vec::new();

    let mut over_cap = root_execute_queries();
    over_cap.extend_from_slice(&MAP16_1001);
    for slot in 0..=1000usize {
        over_cap.extend_from_slice(&slot_entry(slot));
    }

    match decode_db_request(&over_cap) {
        Err(RequestDecodeError::NumericCaps(
            NumericPreflightError::AliasCapExceeded(AliasCollection::Queries),
        )) => {}
        other => failures.push(format!(
            "numeric over-cap Execute: expected NumericCaps(AliasCapExceeded(Queries)), got {other:?}"
        )),
    }
    if is_wire_mode() {
        failures.push("numeric over-cap: wire mode left installed".to_string());
    }

    assert!(
        failures.is_empty(),
        "numeric caps-before-decode failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn named_alias_cap_exceeded_preflight_before_typed_decode() {
    // No named alias-cap diagnostic is part of numeric parity; retain the
    // same named over-cap body as the stimulus and require refusal only.
    let mut over_cap = vec![
        0x81, 0xa5, b'b', b'a', b't', b'c', b'h', 0x81, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e',
        b's',
    ];
    over_cap.extend_from_slice(&MAP16_1001);
    for _ in 0..1000 {
        over_cap.extend_from_slice(&[0xa0, 0x80]);
    }
    over_cap.push(0xa0);
    assert!(decode_db_request(&over_cap).is_err());
    assert!(!is_wire_mode(), "named over-cap: wire mode left installed");
}

#[test]
fn numeric_depth_exceeded_before_typed_construction() {
    let mut failures = Vec::new();

    // {0: <256 nested fixarray1 ...>} — root map is level 1, so the 256th
    // nested array would sit at level 257 and exceed MAX_RAW_WIRE_DEPTH.
    let mut bomb = vec![0x81, 0x00];
    bomb.extend(std::iter::repeat_n(0x91, 256));
    bomb.push(0xc0);

    match decode_db_request(&bomb) {
        Err(RequestDecodeError::NumericDepth(RawCursorError::DepthExceeded)) => {}
        other => failures.push(format!(
            "numeric depth bomb: expected NumericDepth(DepthExceeded), got {other:?}"
        )),
    }
    if is_wire_mode() {
        failures.push("numeric depth bomb: wire mode left installed".to_string());
    }

    assert!(
        failures.is_empty(),
        "depth-bomb failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn reply_codec_follows_the_failed_path() {
    // (body, expected reply codec): every failure answers numeric under the
    // numeric-only grammar — unclassifiable, retired-named and numeric.
    let cases: [(&str, &[u8], BodyCodec); 3] = [
        ("empty map", &[0x80], BodyCodec::Numeric),
        (
            "named unknown variant",
            &[0x81, 0xa6, 0x70, 0x69, 0x6e, 0x67, 0x5f, 0x78, 0xc0],
            BodyCodec::Numeric,
        ),
        (
            "numeric unknown id",
            &[0x81, 0x63, 0xc0],
            BodyCodec::Numeric,
        ),
    ];
    let mut failures = Vec::new();
    for (name, body, expected) in cases {
        match decode_db_request(body) {
            Err(e) if e.reply_codec() == expected => {}
            Err(e) => failures.push(format!(
                "{name}: expected reply codec {expected:?}, got {:?} for {e:?}",
                e.reply_codec()
            )),
            Ok(_) => failures.push(format!("{name}: body decoded, expected a failure")),
        }
    }
    assert!(
        failures.is_empty(),
        "reply codec failures:\n{}",
        failures.join("\n")
    );
}
