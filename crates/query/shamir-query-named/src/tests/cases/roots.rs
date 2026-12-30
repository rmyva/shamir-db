//! Every request root. Where the wire dictionary has a shared vector, its bytes
//! are the judge.

use shamir_query_builder::wire::admin::get_record;
use shamir_query_builder::{cursor, filter, Query};
use shamir_query_types::batch::{BatchRequest, IsolationLevel, VisibilityWait};
use shamir_query_types::wire::{DbRequest, ReplRequest};
use shamir_types::types::record_id::RecordId;

use super::case::{Case, MAIN_NAMES, SECOND, SECOND_NAMES};

pub(in crate::tests) fn roots() -> Vec<Case> {
    [sessions(), transactions(), reads(), credentials()]
        .into_iter()
        .flatten()
        .collect()
}

fn sessions() -> Vec<Case> {
    vec![
        Case::vector(
            "dbrequest-ping",
            r#"{
                "op": "ping"
            }"#,
        ),
        Case::vector(
            "dbrequest-status",
            r#"{
                "op": "status"
            }"#,
        ),
        Case::vector(
            "dbrequest-logout-all",
            r#"{
                "op": "logout",
                "other_sessions": true
            }"#,
        ),
        Case::vector(
            "dbrequest-kick-sessions-one",
            r#"{
                "op": "kick_sessions",
                "user": "alice",
                "session": 7,
                "hmac": "00"
            }"#,
        ),
        Case::vector(
            "dbrequest-kick-sessions-all",
            r#"{
                "op": "kick_sessions",
                "user": "bob",
                "session": null
            }"#,
        ),
        Case::vector(
            "dbrequest-open-rest-session",
            r#"{
                "op": "open_rest_session",
                "authority": "db.example.com:8443"
            }"#,
        ),
        Case::vector(
            "dbrequest-issue-rest-nonces",
            r#"{
                "op": "issue_rest_nonces",
                "count": 4
            }"#,
        ),
        Case::vector(
            "dbrequest-repl-frame-hello",
            r#"{
                "op": "repl",
                "variant": "hello",
                "proto_ver": 1,
                "node_id": "n"
            }"#,
        ),
        Case::request(
            "repl pull",
            r#"{
                "op": "repl",
                "variant": "pull",
                "db": "app",
                "repo": "main",
                "from_version": {"$i64": "9007199254740993"},
                "limit": 100,
                "wait_ms": 250,
                "capabilities": ["identity_fence"]
            }"#,
            DbRequest::Repl(ReplRequest::Pull {
                db: "app".to_owned(),
                repo: "main".to_owned(),
                from_version: (1 << 53) + 1,
                limit: 100,
                wait_ms: Some(250),
                capabilities: Some(vec!["identity_fence".to_owned()]),
            }),
        ),
    ]
}

fn transactions() -> Vec<Case> {
    vec![
        // The shared vectors of these three carry versions the server refuses.
        Case::request(
            "wait_for_visibility",
            r#"{
                "op": "wait_for_visibility",
                "query_version": 5,
                "db": "db0",
                "repo": "main",
                "version": 42,
                "visibility_wait": {"mode": "bounded", "timeout_ms": 250}
            }"#,
            DbRequest::WaitForVisibility {
                query_version: 5,
                db: "db0".to_owned(),
                repo: "main".to_owned(),
                version: 42,
                visibility_wait: VisibilityWait::Bounded { timeout_ms: 250 },
            },
        ),
        Case::request(
            "tx_begin",
            r#"{
                "op": "tx_begin",
                "query_version": 5,
                "db": "db0",
                "repo": "main",
                "isolation": "serializable"
            }"#,
            DbRequest::TxBegin {
                query_version: 5,
                db: "db0".to_owned(),
                repo: "main".to_owned(),
                isolation: Some(IsolationLevel::Serializable),
            },
        ),
        Case::request(
            "tx_commit",
            r#"{
                "op": "tx_commit",
                "query_version": 5,
                "db": "db0",
                "tx_handle": 9,
                "visibility_wait": {"mode": "strict"}
            }"#,
            DbRequest::TxCommit {
                query_version: 5,
                visibility_wait: Some(VisibilityWait::Strict),
                db: "db0".to_owned(),
                tx_handle: 9,
            },
        ),
        Case::vector(
            "dbrequest-tx-rollback",
            r#"{
                "op": "tx_rollback",
                "db": "db0",
                "tx_handle": 9
            }"#,
        ),
        Case::request(
            "tx_execute",
            r#"{
                "op": "tx_execute",
                "query_version": 5,
                "db": "app",
                "tx_handle": {"$u64": "18446744073709551615"},
                "batch": {
                    "id": 1,
                    "return_all": true,
                    "queries": {}
                }
            }"#,
            DbRequest::TxExecute {
                query_version: 5,
                db: "app".to_owned(),
                tx_handle: u64::MAX,
                batch: BatchRequest::default().with_id(1),
            },
        ),
        Case::vector(
            "dbrequest-get-ddl-op-status",
            r#"{
                "op": "get_ddl_op_status",
                "db": "db0",
                "repo": "main",
                "table": "users",
                "op_id": "op-1"
            }"#,
        ),
    ]
}

/// The roots that declare the one repository they read.
fn reads() -> Vec<Case> {
    let query = Query::with_repo("second", "users")
        .with_scope(SECOND_NAMES.rc())
        .where_(filter::eq(&SECOND_NAMES, "age", 37).unwrap())
        .unwrap_build();
    vec![
        Case::request(
            "create_cursor",
            r#"{
                "op": "create_cursor",
                "query_version": 5,
                "db": "app",
                "query": {
                    "from": ["second", "users"],
                    "where": {"op": "eq", "field": ["age"], "value": 37}
                },
                "page_size": 25
            }"#,
            cursor::create_cursor("app", query, 25, SECOND, SECOND_NAMES.incarnation()),
        ),
        Case::request(
            "get_record",
            r#"{
                "op": "get_record",
                "db": "app",
                "repo": "main",
                "table": "users",
                "key": {"$bin": "AQIDBAUGBwgJCgsMDQ4PEA"}
            }"#,
            get_record(
                "app",
                "main",
                "users",
                "8DfbjXLth7APvt3qQPgtf".parse::<RecordId>().unwrap(),
                MAIN_NAMES.incarnation(),
            ),
        ),
        Case::vector(
            "dbrequest-fetch-next",
            r#"{
                "op": "fetch_next",
                "cursor_id": 5,
                "page_size": 7
            }"#,
        ),
        Case::vector(
            "dbrequest-fetch-next-none",
            r#"{
                "op": "fetch_next",
                "cursor_id": 5
            }"#,
        ),
        Case::vector(
            "dbrequest-cancel-cursor",
            r#"{
                "op": "cancel_cursor",
                "cursor_id": 5
            }"#,
        ),
    ]
}

fn credentials() -> Vec<Case> {
    // 01 02 .. 20, the public key of the shared vectors.
    let key = r#"{"$bin": "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA"}"#;
    // 01 02 .. 40, their signature.
    let signature = concat!(
        r#"{"$bin": "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8w"#,
        r#"MTIzNDU2Nzg5Ojs8PT4_QA"}"#
    );
    vec![
        Case::vector(
            "dbrequest-create-scram-user",
            r#"{
                "op": "create_scram_user",
                "name": "alice",
                "password": "pw",
                "roles": ["reader"],
                "hmac": "cafe"
            }"#,
        ),
        Case::vector(
            "dbrequest-create-scram-user-none",
            r#"{
                "op": "create_scram_user",
                "name": "alice",
                "password": "pw"
            }"#,
        ),
        Case::vector(
            "dbrequest-set-superuser",
            r#"{
                "op": "set_superuser",
                "user": "bob",
                "on": true,
                "hmac": "beef"
            }"#,
        ),
        Case::vector(
            "dbrequest-set-replicator",
            r#"{
                "op": "set_replicator",
                "user": "carol",
                "on": false
            }"#,
        ),
        Case::vector(
            "dbrequest-change-password-challenge",
            r#"{
                "op": "change_password_challenge",
                "client_nonce_cp": {"$bin": "AQID"}
            }"#,
        ),
        Case::vector(
            "dbrequest-change-password-verify-revoke-all",
            r#"{
                "op": "change_password_verify",
                "client_proof_old": {"$bin": "Ag"},
                "new_salt": {"$bin": "Aw"},
                "new_stored_key": {"$bin": "BA"},
                "new_server_key": {"$bin": "BQ"},
                "active_keys": "revoke_all"
            }"#,
        ),
        Case::vector(
            "dbrequest-list-auth-keys-self",
            r#"{
                "op": "list_auth_keys"
            }"#,
        ),
        Case::vector(
            "dbrequest-begin-auth-key-enrollment-user",
            &format!(
                r#"{{
                    "op": "begin_auth_key_enrollment",
                    "for_user": "bob",
                    "algorithm": "ed25519",
                    "public_key": {key},
                    "label": "lab"
                }}"#
            ),
        ),
        Case::vector(
            "dbrequest-add-auth-key-self",
            &format!(
                r#"{{
                    "op": "add_auth_key",
                    "for_user": null,
                    "challenge_id": "ch-1",
                    "public_key": {key},
                    "signature": {signature}
                }}"#
            ),
        ),
        Case::vector(
            "dbrequest-revoke-auth-key-user",
            r#"{
                "op": "revoke_auth_key",
                "for_user": "dave",
                "kid": "k-1"
            }"#,
        ),
    ]
}
