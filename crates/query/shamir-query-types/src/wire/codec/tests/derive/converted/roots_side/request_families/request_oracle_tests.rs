//! Root-oracle for [`DbRequest`] (task #221 step 6, root-oracle shard):
//! exhaustive 23-variant coverage of the numeric wire grammar.
//!
//! Per sample (declaration-order variant id from `db_message.rs`):
//! 1. named bytes via `rmp_serde::to_vec_named` (the pre-existing named form),
//! 2. numeric bytes via `wire_encode` (WireCodec + IndexedKeys),
//! 3. numeric variant prefix/id assertion,
//! 4. `wire_decode` roundtrip with exhaustive variant identification,
//! 5. strict `wire_decode` REFUSES the named bytes (string identifier),
//! 6. normal `rmp_serde::from_slice` REFUSES the numeric bytes,
//! 7. unit variants additionally decode from the `{id: nil}` map form.

use super::fixtures::*;
use crate::auth::SecretString;
use crate::batch::{IsolationLevel, VisibilityWait};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::{ChangePasswordSecrets, CursorId, DbRequest, ReplRequest};
use shamir_types::types::record_id::RecordId;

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
    ]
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
fn db_request_numeric_oracle_exhaustive_all_23_variants() {
    assert_eq!(
        BLOCKED.len(),
        0,
        "ratcheted BLOCKED payload types must be empty: {BLOCKED:?}"
    );

    let table = samples();
    assert_eq!(table.len(), 23, "DbRequest must keep 23 variants");

    let mut failures: Vec<String> = Vec::new();

    for (name, id, value) in table {
        let is_unit = matches!(name, "Ping" | "Status");

        // Sample integrity: the value really is the named variant.
        if variant_name(&value) != name {
            failures.push(format!("[{name}] sample/variant mismatch"));
            continue;
        }

        // 1. Named bytes, for variants whose nested payload types still admit
        // their legacy local representation. For the three batch-bearing
        // variants the local serializer's "named" output embeds the
        // numeric-keyed manual `BatchRequest` grammar, so it is NOT a valid
        // named-form oracle; each of those roots carries its OWN exact legacy
        // named refusal fixture below instead. NO other sample is skipped.
        let named = if matches!(name, "Execute" | "TxExecute" | "CreateCursor") {
            None
        } else {
            match rmp_serde::to_vec_named(&value) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    failures.push(format!("[{name}/named-encode] rmp_serde error: {error}"));
                    None
                }
            }
        };

        // 2. Numeric bytes (WireCodec + IndexedKeys). Production emits the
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

        // 3. Numeric variant prefix/id: unit -> bare id; payload -> {id: ..}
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

        // Numeric roundtrip is authoritative for this root. Refuse the former
        // named form whenever nested field-bearing payloads are present.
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
        // 6. Strict decode refuses the named bytes (string identifier). Each
        //    batch-bearing variant uses its OWN per-root exact LEGACY named
        //    field-bearing fixture (correct map length for the pairs it
        //    writes, retired member 12, no §B member 13 `scopes`) fed through
        //    the numeric wire decoder — the TxExecute fixture is never reused
        //    for Execute/CreateCursor.
        let named_refusal_stimulus = match name {
            "Execute" => execute_legacy_named(),
            "TxExecute" => tx_execute_nested_named(),
            "CreateCursor" => create_cursor_legacy_named(),
            _ => {
                let Some(named_bytes) = named.as_deref() else {
                    failures.push(format!(
                        "[{name}/strict-refusal] no named bytes (encode failed above)"
                    ));
                    continue;
                };
                named_bytes.to_vec()
            }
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

        // 7. The normal named codec refuses the numeric bytes (the buffered
        //    integer tag key never matches the string `op` tag).
        if let Some(numeric) = numeric.as_deref() {
            if rmp_serde::from_slice::<DbRequest>(numeric).is_ok() {
                failures.push(format!(
                    "[{name}/named-refusal] from_slice ACCEPTED the numeric bytes"
                ));
            }
        }

        // 8. Unit variants also decode from the `{id: nil}` map form.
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

        // Wire mode must not leak between samples.
        if crate::wire::codec::is_wire_mode() {
            failures.push(format!("[{name}/mode-leak] wire mode left installed"));
        }
    }

    assert!(
        failures.is_empty(),
        "DbRequest root-oracle failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
