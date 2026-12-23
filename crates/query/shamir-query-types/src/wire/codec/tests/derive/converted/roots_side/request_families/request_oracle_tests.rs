//! Root-oracle for [`DbRequest`] (task #221 step 6, root-oracle shard):
//! exhaustive 27-variant coverage of the numeric wire grammar.
//!
//! Per sample (declaration-order variant id from `db_message.rs`):
//! 1. numeric bytes via `wire_encode` (WireCodec + IndexedKeys),
//! 2. numeric variant prefix/id assertion,
//! 3. `wire_decode` roundtrip with exhaustive variant identification,
//! 4. strict `wire_decode` REFUSES a named frame (string identifier),
//! 5. unit variants additionally decode from the `{id: nil}` map form.

use super::fixtures::*;
use crate::auth::auth_key::AuthKeyAlgorithm;
use crate::auth::SecretString;
use crate::batch::{IsolationLevel, VisibilityWait};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::{ActiveKeysChoice, ChangePasswordSecrets, CursorId, DbRequest, ReplRequest};
use shamir_types::mpack;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

// ---------------------------------------------------------------------------
// Exhaustive variant identification — a NEW DbRequest VARIANT BREAKS
// COMPILATION here (no wildcard arm).
// ---------------------------------------------------------------------------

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
        DbRequest::CreateCursor { .. } => "CreateCursor",
        DbRequest::FetchNext { .. } => "FetchNext",
        DbRequest::CancelCursor { .. } => "CancelCursor",
        DbRequest::GetDdlOpStatus { .. } => "GetDdlOpStatus",
        DbRequest::Status => "Status",
        DbRequest::GetRecord { .. } => "GetRecord",
        DbRequest::ListAuthKeys { .. } => "ListAuthKeys",
        DbRequest::BeginAuthKeyEnrollment { .. } => "BeginAuthKeyEnrollment",
        DbRequest::AddAuthKey { .. } => "AddAuthKey",
        DbRequest::RevokeAuthKey { .. } => "RevokeAuthKey",
        DbRequest::Logout { .. } => "Logout",
        DbRequest::KickSessions { .. } => "KickSessions",
        DbRequest::OpenRestSession { .. } => "OpenRestSession",
        DbRequest::IssueRestNonces { .. } => "IssueRestNonces",
    }
}

/// `(variant name, declaration-order id, value)` sample table — one entry per
/// `DbRequest` variant, ids are the zero-based declaration indices in
/// `db_message.rs`.
fn samples() -> Vec<(&'static str, u8, DbRequest)> {
    vec![
        ("Ping", 0, DbRequest::Ping),
        (
            "WaitForVisibility",
            1,
            DbRequest::WaitForVisibility {
                query_version: 5,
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
                query_version: 5,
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
                query_version: 5,
                db: "db0".into(),
                repo: "main".into(),
                isolation: Some(IsolationLevel::Serializable),
            },
        ),
        (
            "TxExecute",
            5,
            DbRequest::TxExecute {
                query_version: 5,
                db: "db0".into(),
                tx_handle: 9,
                batch: batch_request(),
            },
        ),
        (
            "TxCommit",
            6,
            DbRequest::TxCommit {
                query_version: 5,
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
                active_keys: ActiveKeysChoice::RevokeAll,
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
            "CreateCursor",
            17,
            DbRequest::CreateCursor {
                query_version: 5,
                db: "db0".into(),
                query: read_query(),
                page_size: 10,
                scopes: scope_table(),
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
                scopes: scope_table(),
            },
        ),
        (
            "ListAuthKeys",
            28,
            DbRequest::ListAuthKeys {
                for_user: Some("alice".into()),
            },
        ),
        (
            "BeginAuthKeyEnrollment",
            29,
            DbRequest::BeginAuthKeyEnrollment {
                for_user: None,
                algorithm: AuthKeyAlgorithm::Ed25519,
                public_key: vec![1, 2, 3],
                label: "lab".into(),
            },
        ),
        (
            "AddAuthKey",
            30,
            DbRequest::AddAuthKey {
                for_user: Some("bob".into()),
                challenge_id: "ch-1".into(),
                public_key: vec![4, 5],
                signature: vec![6, 7, 8],
            },
        ),
        (
            "RevokeAuthKey",
            31,
            DbRequest::RevokeAuthKey {
                for_user: None,
                kid: "k-1".into(),
            },
        ),
        (
            "Logout",
            32,
            DbRequest::Logout {
                other_sessions: true,
            },
        ),
        (
            "KickSessions",
            33,
            DbRequest::KickSessions {
                user: "alice".into(),
                session: Some(7),
                hmac: Some("00".into()),
            },
        ),
        (
            "OpenRestSession",
            34,
            DbRequest::OpenRestSession {
                authority: "db.example.com:8443".into(),
            },
        ),
        (
            "IssueRestNonces",
            35,
            DbRequest::IssueRestNonces { count: 4 },
        ),
    ]
}

/// The internally tagged `{"op": <snake_case name>}` frame of a variant.
fn named_tag_frame(name: &str) -> Vec<u8> {
    let mut op = String::new();
    for (index, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && index > 0 {
            op.push('_');
        }
        op.push(c.to_ascii_lowercase());
    }
    rmp_serde::to_vec_named(&mpack!({ "op": @ QueryValue::Str(op) })).expect("named frame")
}

// ---------------------------------------------------------------------------
// Ratcheted BLOCKED list
// ---------------------------------------------------------------------------

/// Payload types that cannot be traversed NUMERICALLY on this base. The
/// step 3-5 shards are converted and the samples above avoid pending step 7
/// reply DTOs entirely, so this list is empty; the length assertion is the
/// ratchet — adding an entry requires an owner decision, and any step 7
/// payload type reached from a sample must land here with its exact
/// variant/type path.
const BLOCKED: &[&str] = &[];

// ---------------------------------------------------------------------------
// Oracle
// ---------------------------------------------------------------------------

#[test]
fn db_request_numeric_oracle_exhaustive_all_27_variants() {
    assert_eq!(
        BLOCKED.len(),
        0,
        "ratcheted BLOCKED payload types must be empty: {BLOCKED:?}"
    );

    let table = samples();
    assert_eq!(table.len(), 27, "DbRequest must keep 27 variants");

    let mut failures: Vec<String> = Vec::new();

    for (name, id, value) in table {
        let is_unit = matches!(name, "Ping" | "Status");

        // Sample integrity: the value really is the named variant.
        if variant_name(&value) != name {
            failures.push(format!("[{name}] sample/variant mismatch"));
            continue;
        }

        // Numeric bytes (WireCodec + IndexedKeys). Production emits the
        //    design frame: typed `scopes` at batch member 13 (top-level
        //    batches only; nested batches inherit), retired member 12 never
        //    written, and §B member 4 `scopes` on CreateCursor/GetRecord.
        let numeric = match wire_encode(&value) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                failures.push(format!(
                    "[{name}/numeric-encode] wire_encode error: {error}"
                ));
                None
            }
        };

        // Numeric variant prefix/id: unit -> bare id; payload -> {id: ..}
        //    as a one-entry fixmap (every id here is < 16, so the header is
        //    0x81 and the id is a single-byte positive fixint). Checked for
        //    EVERY sample that produced numeric bytes.
        if is_unit {
            match numeric.as_deref() {
                Some(numeric) if numeric != [id] => failures.push(format!(
                    "[{name}/numeric-prefix] expected bare id {id:#04x}, got {numeric:02x?}"
                )),
                Some(_) => {}
                None => failures.push(format!(
                    "[{name}/numeric-prefix] no numeric bytes (encode failed above)"
                )),
            }
        } else {
            match numeric.as_deref() {
                Some(numeric) if numeric.len() < 2 || numeric[0] != 0x81 || numeric[1] != id => {
                    failures.push(format!(
                        "[{name}/numeric-prefix] expected {{id {id}}} one-entry map \
                         (0x81 {id:#04x} prefix), got {:02x?} prefix",
                        &numeric[..numeric.len().min(2)]
                    ));
                }
                Some(_) => {}
                None => failures.push(format!(
                    "[{name}/numeric-prefix] no numeric bytes (encode failed above)"
                )),
            }
        }

        // GetRecord scopes (design §B member 4): the merged typed
        // `DbRequest::GetRecord` carries `scopes: Vec<ScopeTable>`, so the
        // sample produces the design frame POSITIVELY. Pin it byte-by-byte
        // against the fixture: 70 bytes, root {22: payload}, payload map ids
        // {0 db, 1 repo, 2 table, 3 key, 4 scopes}, scopes =
        // [["main", bin16(00..0f)]].
        if name == "GetRecord" {
            assert_eq!(
                GET_RECORD_DESIGN_NUMERIC.len(),
                GET_RECORD_DESIGN_NUMERIC_LEN,
                "GetRecord design fixture length recount"
            );
            let numeric = numeric
                .as_deref()
                .expect("GetRecord must produce numeric bytes");
            assert_eq!(numeric, GET_RECORD_DESIGN_NUMERIC);
            // Positive design-frame decode reconstructs the typed sample.
            match wire_decode::<DbRequest>(GET_RECORD_DESIGN_NUMERIC) {
                Ok(decoded) if variant_name(&decoded) == "GetRecord" => {}
                Ok(decoded) => failures.push(format!(
                    "[GetRecord/design-decode] decoded as {}",
                    variant_name(&decoded)
                )),
                Err(error) => failures.push(format!(
                    "[GetRecord/design-decode] wire_decode error: {error:?}"
                )),
            }
        }

        // Numeric roundtrip is authoritative for this root.
        if let Some(numeric) = numeric.as_deref() {
            let decoded = wire_decode::<DbRequest>(numeric);
            match decoded {
                Ok(decoded) if variant_name(&decoded) == name => {}
                Ok(decoded) => failures.push(format!(
                    "[{name}/roundtrip-variant] decoded as {}",
                    variant_name(&decoded)
                )),
                Err(error) => {
                    failures.push(format!("[{name}/roundtrip] wire_decode error: {error:?}"))
                }
            }
        }
        // Strict decode refuses a named frame (string identifier). Each
        //    batch-bearing variant uses its OWN per-root exact LEGACY named
        //    field-bearing fixture (correct map length for the pairs it
        //    writes, retired member 12, no §B member 13 `scopes`).
        let named_refusal_stimulus = match name {
            "Execute" => execute_legacy_named(),
            "TxExecute" => tx_execute_nested_named(),
            "CreateCursor" => create_cursor_legacy_named(),
            _ => named_tag_frame(name),
        };
        match wire_decode::<DbRequest>(&named_refusal_stimulus) {
            Ok(_) => failures.push(format!(
                "[{name}/strict-refusal] wire_decode ACCEPTED the named bytes"
            )),
            Err(error) => {
                if !typed_error_contract::matches(&error, Expected::InvalidIdentifier) {
                    failures.push(format!(
                        "[{name}/strict-refusal] expected InvalidIdentifier, got {error:?}"
                    ));
                }
            }
        }

        // Unit variants also decode from the `{id: nil}` map form.
        if is_unit {
            let nil_form = [0x81, id, 0xc0];
            match wire_decode::<DbRequest>(&nil_form) {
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
    }

    assert!(
        failures.is_empty(),
        "DbRequest root-oracle failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The token request ids 13-16 are permanent tombstones: historical numeric
/// frames — both the bare `[id]` unit form and the `{id: nil}` map form — are
/// refused with the typed `InvalidIdentifier` contract class.
#[test]
fn db_request_refuses_historical_numeric_token_frames_as_invalid_identifiers() {
    for id in 13u8..=16 {
        let frames: [&[u8]; 2] = [&[id], &[0x81, id, 0xc0]];
        for bytes in frames {
            let error = wire_decode::<DbRequest>(bytes)
                .expect_err("historical token request frames must be refused");
            assert!(
                typed_error_contract::matches(&error, Expected::InvalidIdentifier),
                "historical request id {id} frame {bytes:02x?}: expected InvalidIdentifier, got {error:?}"
            );
        }
    }
}
