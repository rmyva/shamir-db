//! The request roots beside `execute`.

use shamir_query_builder::batch::Isolation;
use shamir_query_builder::wire::admin::{
    auth_key, issue_rest_nonces, kick_sessions, logout, open_rest_session, status,
};
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::{cursor, filter, Query};
use shamir_query_types::batch::VisibilityWait;
use shamir_query_types::wire::{
    ActiveKeysChoice, AuthKeyAlgorithm, ChangePasswordSecrets, CursorId, DbRequest, ReplRequest,
};

use super::app::{App, Rows};
use super::catalogue::sixteen;
use crate::{OfflineRequest, RecordId, UNSIGNED};

pub(super) fn rows(app: &App) -> Rows {
    [
        transactions(app),
        cursors(app),
        sessions(),
        replication(),
        accounts(),
        keys(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn transactions(app: &App) -> Rows {
    let begin = |isolation| OfflineRequest::tx_begin("app", "main", isolation);
    let commit = |wait| OfflineRequest::tx_commit("app", 41, wait);
    let bounded = VisibilityWait::Bounded { timeout_ms: 250 };
    let wait = DbRequest::WaitForVisibility {
        query_version: 5,
        db: "app".to_owned(),
        repo: "main".to_owned(),
        version: (1 << 53) + 1,
        visibility_wait: bounded,
    };
    let mut batch = app.batch();
    let row = doc().set("age", 37).unwrap();
    batch
        .try_insert("a", insert("users").row(row), &app.main)
        .unwrap();
    vec![
        ("tx_begin", begin(None)),
        ("tx_begin snapshot", begin(Some(Isolation::Snapshot))),
        (
            "tx_begin serializable",
            begin(Some(Isolation::Serializable)),
        ),
        ("tx_begin pessimistic", begin(Some(Isolation::Pessimistic))),
        (
            "tx_execute",
            OfflineRequest::tx_execute("app", u64::MAX, batch).unwrap(),
        ),
        ("tx_commit", commit(None)),
        ("tx_commit strict", commit(Some(VisibilityWait::Strict))),
        ("tx_commit bounded", commit(Some(bounded))),
        ("tx_rollback", OfflineRequest::tx_rollback("app", 41)),
        ("wait_for_visibility", wait.into()),
        ("execute", app.read(app.users())),
    ]
}

fn cursors(app: &App) -> Rows {
    let open = |query: Query| OfflineRequest::create_cursor("app", &app.names, query, 25).unwrap();
    let of_age = filter::eq(&app.main, "age", 37).unwrap();
    let never = filter::eq(&app.main, "never", 7).unwrap();
    let second = Query::with_repo("second", "users").with_scope(app.second.clone());
    let key = RecordId(sixteen());
    vec![
        ("create_cursor", open(app.users().where_(of_age))),
        ("create_cursor in another repository", open(second)),
        (
            "create_cursor with an unknown name",
            open(app.users().where_(never)),
        ),
        (
            "fetch_next",
            cursor::fetch_next(CursorId(17), Some(25)).into(),
        ),
        (
            "fetch_next of the same size",
            cursor::fetch_next(CursorId(17), None).into(),
        ),
        ("cancel_cursor", cursor::cancel_cursor(CursorId(17)).into()),
        (
            "get_record",
            OfflineRequest::get_record("app", "second", "users", key),
        ),
    ]
}

fn sessions() -> Rows {
    let ddl_status = DbRequest::GetDdlOpStatus {
        db: "app".to_owned(),
        repo: "main".to_owned(),
        table: "users".to_owned(),
        op_id: "op-1".to_owned(),
    };
    vec![
        ("ping", DbRequest::Ping.into()),
        ("status", status().into()),
        ("get_ddl_op_status", ddl_status.into()),
        ("logout", logout(false).into()),
        ("logout everywhere", logout(true).into()),
        (
            "kick_sessions",
            kick_sessions("alice").session(19).build().into(),
        ),
        ("kick_sessions all", kick_sessions("alice").build().into()),
        (
            "open_rest_session",
            open_rest_session("db.example.com:8443").into(),
        ),
        ("issue_rest_nonces", issue_rest_nonces(4).into()),
    ]
}

fn replication() -> Rows {
    let hello = DbRequest::Repl(ReplRequest::Hello {
        proto_ver: 1,
        node_id: "node-1".to_owned(),
        capabilities: Some(vec!["identity_fence".to_owned()]),
    });
    let pull = DbRequest::Repl(ReplRequest::Pull {
        db: "app".to_owned(),
        repo: "main".to_owned(),
        from_version: (1 << 53) + 1,
        limit: 100,
        wait_ms: Some(250),
        capabilities: None,
    });
    vec![("repl hello", hello.into()), ("repl pull", pull.into())]
}

/// `len` bytes that count up from `first`.
fn bytes(first: u8, len: u8) -> Vec<u8> {
    (first..first + len).collect()
}

fn accounts() -> Rows {
    let create = DbRequest::CreateScramUser {
        name: "alice".to_owned(),
        password: "not-a-secret".into(),
        roles: vec!["reader".to_owned()],
        hmac: Some(UNSIGNED.to_owned()),
    };
    let superuser = DbRequest::SetSuperuser {
        user: "bob".to_owned(),
        on: true,
        hmac: None,
    };
    let replicator = DbRequest::SetReplicator {
        user: "carol".to_owned(),
        on: false,
        hmac: None,
    };
    let challenge = DbRequest::ChangePasswordChallenge {
        client_nonce_cp: bytes(1, 32),
    };
    let verify = |active_keys| {
        DbRequest::ChangePasswordVerify(ChangePasswordSecrets {
            client_proof_old: bytes(1, 32),
            new_salt: bytes(2, 16),
            new_stored_key: bytes(3, 32),
            new_server_key: bytes(4, 32),
            active_keys,
        })
    };
    vec![
        ("create_scram_user", create.into()),
        ("set_superuser", superuser.into()),
        ("set_replicator", replicator.into()),
        ("change_password_challenge", challenge.into()),
        (
            "change_password_verify keep_active",
            verify(ActiveKeysChoice::KeepActive).into(),
        ),
        (
            "change_password_verify revoke_all",
            verify(ActiveKeysChoice::RevokeAll).into(),
        ),
    ]
}

fn keys() -> Rows {
    let (public, signature) = (bytes(1, 32), bytes(1, 64));
    let algorithm = AuthKeyAlgorithm::Ed25519;
    let begin = auth_key::begin_auth_key_enrollment(algorithm, public.clone(), "laptop");
    let add = auth_key::add_auth_key("challenge-7", public, signature);
    let revoke = auth_key::revoke_auth_key("key_7").for_user("alice");
    let list = auth_key::list_auth_keys;
    vec![
        ("list_auth_keys", list().for_user("alice").build().into()),
        ("list_auth_keys of the caller", list().build().into()),
        (
            "begin_auth_key_enrollment",
            begin.for_user("alice").build().into(),
        ),
        ("add_auth_key", add.build().into()),
        ("revoke_auth_key", revoke.build().into()),
    ]
}
