//! The administrator who logged in with the bootstrap token chooses the
//! account's first password with an ordinary password change (the token is the
//! old password), once.

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{ActiveKeysChoice, Client};
use shamir_connect::common::crypto::sha256;
use shamir_server::audit_appender::FjallAuditAppender;
use shamir_server::server_meta::ServerMetaStore;
use shamir_server::user_directory::FjallUserDirectory;

use super::support::{connect, launch, reopen, with_token};

const FIRST: &str = "the first password of the admin";
const SECOND: &str = "the second password of the admin";

async fn change(client: &Client, old: &str, new: &str) -> Result<(), shamir_client::ClientError> {
    client
        .change_password(
            Zeroizing::new(old.as_bytes().to_vec()),
            Zeroizing::new(new.as_bytes().to_vec()),
            ActiveKeysChoice::KeepActive,
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_token_session_sets_the_first_password_once() {
    let temp = TempDir::new().expect("tempdir");
    let token_file = temp.path().join("bootstrap_token.txt");
    let handle = launch(&temp, with_token).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    let token = std::fs::read_to_string(&token_file).expect("token file");

    let by_token = connect(addr, "admin", &token).await.expect("token login");
    assert!(!token_file.exists(), "the token login consumes the token");
    change(&by_token, "not the token at all", FIRST)
        .await
        .expect_err("the old password of this session is the token");
    change(&by_token, &token, FIRST)
        .await
        .expect("the first password");

    assert!(
        connect(addr, "admin", &token).await.is_err(),
        "token is dead"
    );
    let owner = connect(addr, "admin", FIRST).await.expect("new password");
    change(&owner, &token, SECOND)
        .await
        .expect_err("an ordinary session needs the current password");
    change(&owner, FIRST, SECOND)
        .await
        .expect("ordinary change");
    handle.shutdown().await;

    // A token row left over from a failed rotation, already expired: the boot
    // sweep must drop it and leave the chosen password alone.
    {
        let meta = reopen(|| ServerMetaStore::open_or_init(temp.path().join("server_meta"))).await;
        std::fs::write(&token_file, &token).expect("left-over token file");
        meta.set_bootstrap_token("admin", sha256(token.as_bytes()), 1, token_file.clone())
            .expect("left-over row");
    }
    let handle = launch(&temp, with_token).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    assert!(!token_file.exists(), "the sweep removed the left-over file");
    connect(addr, "admin", SECOND)
        .await
        .expect("the chosen password survives the sweep")
        .close()
        .await;
    handle.shutdown().await;

    let events = FjallAuditAppender::read_log_for_verify(temp.path()).expect("audit log");
    let set = events
        .iter()
        .filter(|e| e.event == "bootstrap_password_set" && e.user == "admin");
    assert_eq!(
        set.count(),
        1,
        "the server audit log names the first password"
    );

    let users = reopen(|| FjallUserDirectory::open(temp.path().join("users"))).await;
    assert!(users.password_chosen("admin").expect("flag"));
    let actions: Vec<String> = users
        .list_auth_key_audit_records()
        .expect("audit")
        .iter()
        .map(|record| format!("{:?}", record.action))
        .collect();
    assert_eq!(
        actions,
        ["SetInitialPasswordKeptKeys", "ChangePasswordKeptKeys"]
    );
}
