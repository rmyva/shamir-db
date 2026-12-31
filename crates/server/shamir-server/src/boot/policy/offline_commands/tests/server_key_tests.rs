//! Key replacement on a stopped data directory.

use clap::Parser;
use shamir_connect::common::crypto::sha256;
use shamir_sync::format_stamp::StampError;
use tempfile::TempDir;

use crate::audit_appender::FjallAuditAppender;
use crate::server::{Cli, Subcmd};
use crate::server_key::{run, ReplaceKeyError, ReplaceServerKeyArgs, ReplaceServerKeyReport};
use crate::server_meta::{validate_jack_answer_for_replace, ServerMetaStore};
use crate::tests::boot::format_stamp::support::{write_newer_stamp, DirSnapshot};

#[derive(Debug, PartialEq, Eq)]
struct Keys {
    public: [u8; 32],
    previous: Option<[u8; 32]>,
    overlap_until: Option<u64>,
    version: u64,
    server_secret: [u8; 32],
    lockout_secret: [u8; 32],
    ticket: ([u8; 32], Option<[u8; 32]>),
    jack: Option<[u8; 32]>,
    audit: [u8; 32],
}

fn meta(temp: &TempDir) -> ServerMetaStore {
    ServerMetaStore::open_or_init(temp.path().join("server_meta")).expect("server_meta")
}

fn keys(temp: &TempDir) -> Keys {
    let store = meta(temp);
    let identity = store.identity_state().expect("identity");
    let public = identity.current_pub();
    let has_jack = store.has_jack_answer_seed().expect("answer presence");
    let jack = has_jack.then(|| {
        let keypair = store.jack_answer_key().expect("answer key");
        keypair.public_bytes()
    });
    let secrets = store.server_secrets().expect("secrets");
    Keys {
        public,
        previous: identity.previous_pub(),
        overlap_until: identity.rotation_until_ns(),
        version: identity.current_version(),
        server_secret: secrets.server_secret,
        lockout_secret: secrets.lockout_secret,
        ticket: store.ticket_keys().expect("ticket"),
        jack,
        audit: store.audit_chain_key().expect("audit key"),
    }
}

/// A store in the middle of a planned rotation and of a ticket-key overlap.
fn data_dir() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    let store = meta(&temp);
    let _answer = store.jack_answer_key().expect("answer key");
    store
        .store_identity_after_rotate([2; 32], [1; 32], u64::MAX, 1)
        .expect("rotate identity");
    store.rotate_ticket_key([3; 32], 1).expect("rotate ticket");
    drop(store);
    temp
}

fn replace(temp: &TempDir, confirmed: bool) -> Result<ReplaceServerKeyReport, ReplaceKeyError> {
    let args = ReplaceServerKeyArgs {
        actor: "test-operator".to_string(),
    };
    run(temp.path(), &args, || confirmed)
}

#[test]
fn the_new_key_stands_alone_and_the_copied_secrets_are_gone() {
    let temp = data_dir();
    let before = keys(&temp);

    let report = replace(&temp, true).expect("replace");

    let after = keys(&temp);
    assert_ne!(after.public, before.public);
    assert_eq!(after.version, before.version + 1);
    assert_eq!(after.previous, None);
    assert_eq!(after.overlap_until, None);
    let snapshot = meta(&temp).identity_state().expect("identity").snapshot();
    assert!(snapshot.previous_signer.is_none());
    assert!(snapshot.rotation_proof.is_none());
    assert!(!snapshot.rotation_active);
    let identity = meta(&temp).identity_state().expect("identity");
    assert!(!identity.is_ticket_version_acceptable(before.version));
    assert_ne!(after.server_secret, before.server_secret);
    assert_ne!(after.lockout_secret, before.lockout_secret);
    assert_ne!(after.ticket.0, before.ticket.0);
    assert_eq!(after.ticket.1, None);
    assert_eq!(after.audit, before.audit);
    assert_eq!(report.previous_pin, sha256(&before.public));
    assert_eq!(report.pin, sha256(&after.public));
    assert_eq!(report.jack_public_key, after.jack);
    assert_eq!(report.key_version, after.version);
    assert_eq!(report.unrecorded, None);

    let text = report.to_string();
    assert!(text.contains(&hex::encode(report.pin)));
    for secret in [
        after.server_secret,
        after.lockout_secret,
        after.ticket.0,
        after.audit,
    ] {
        assert!(!text.contains(&hex::encode(secret)));
    }
    let entries = FjallAuditAppender::read_log_for_verify(temp.path()).expect("audit log");
    let recorded = entries
        .iter()
        .filter(|entry| entry.event == "replace_server_key")
        .count();
    assert_eq!(recorded, 2, "intent and outcome");
}

#[test]
fn an_unconfirmed_run_changes_nothing() {
    let temp = data_dir();
    let before = keys(&temp);

    let refused = replace(&temp, false);

    assert!(matches!(refused, Err(ReplaceKeyError::Declined)));
    assert_eq!(keys(&temp), before);
}

#[test]
fn newer_format_refuses_key_replacement_without_changes() {
    let temp = data_dir();
    write_newer_stamp(temp.path());
    let before = DirSnapshot::take(temp.path());
    let refused = replace(&temp, true);

    assert!(
        matches!(
            refused,
            Err(ReplaceKeyError::Format(StampError::NewerEpoch { .. }))
        ),
        "{refused:?}"
    );
    before.assert_unchanged(temp.path());
}

#[test]
fn a_held_data_directory_is_refused() {
    let temp = data_dir();
    let before = keys(&temp);
    let lock = shamir_sync::durability::maintenance_lock::acquire_with(temp.path(), |_| {
        ReplaceKeyError::Locked(temp.path().to_path_buf())
    })
    .expect("lock");

    let refused = replace(&temp, true);

    assert!(matches!(refused, Err(ReplaceKeyError::Locked(_))));
    drop(lock);
    assert_eq!(keys(&temp), before);
}

#[test]
fn a_directory_without_metadata_is_refused_and_stays_without() {
    let temp = TempDir::new().expect("tempdir");

    let refused = replace(&temp, true);

    assert!(matches!(refused, Err(ReplaceKeyError::NoServerData(_))));
    assert!(!temp.path().join("server_meta").exists());

    std::fs::create_dir(temp.path().join("server_meta")).expect("mkdir");
    let refused = replace(&temp, true);
    assert!(matches!(refused, Err(ReplaceKeyError::Meta(_))));
}

#[test]
fn replacement_keeps_an_absent_answer_seed_absent() {
    let temp = TempDir::new().expect("tempdir");
    let _store = meta(&temp);
    drop(_store);
    let report = replace(&temp, true).expect("replace");
    assert_eq!(report.jack_public_key, None);
    let reopened = meta(&temp);
    assert!(!reopened
        .has_jack_answer_seed()
        .expect("answer remains absent"));
}

#[test]
fn replacement_rotates_existing_answer_key_and_reports_its_public_key() {
    let temp = data_dir();
    let before = keys(&temp).jack.expect("answer created");
    let report = replace(&temp, true).expect("replace");
    let after = keys(&temp).jack.expect("answer remains present");
    assert_ne!(before, after);
    assert_eq!(report.jack_public_key, Some(after));
    let shown = report.to_string();
    for form in [
        hex::encode(after),
        super::super::jack_public_key::base64url(&after),
        shamir_server_security::jack_key_id(&after),
    ] {
        assert!(shown.contains(&form), "{form} is missing in {shown}");
    }
}

#[test]
fn replacement_refuses_malformed_answer_row_without_key_changes() {
    let temp = data_dir();
    let before = keys(&temp);
    let store = meta(&temp);
    let malformed_answer = b"hostile malformed answer row";
    store.set_raw_row_for_test("jack_answer_v1", malformed_answer);
    assert!(validate_jack_answer_for_replace(&store).is_err());
    drop(store);
    let refused = replace(&temp, true);
    assert!(matches!(refused, Err(ReplaceKeyError::Meta(_))));
    let after = meta(&temp);
    let identity = after.identity_state().expect("identity remains readable");
    let secrets = after.server_secrets().expect("secrets remain readable");
    assert_eq!(identity.current_pub(), before.public);
    assert_eq!(identity.previous_pub(), before.previous);
    assert_eq!(identity.rotation_until_ns(), before.overlap_until);
    assert_eq!(identity.current_version(), before.version);
    assert_eq!(secrets.server_secret, before.server_secret);
    assert_eq!(secrets.lockout_secret, before.lockout_secret);
    assert_eq!(
        after.ticket_keys().expect("ticket remains readable"),
        before.ticket
    );
    assert_eq!(
        after.audit_chain_key().expect("audit key remains readable"),
        before.audit
    );
    assert_eq!(
        after.blob_for_test("jack_answer_v1").as_deref(),
        Some(malformed_answer.as_slice())
    );
}

#[test]
fn a_damaged_identity_row_is_refused_and_nothing_else_changes() {
    let temp = data_dir();
    let store = meta(&temp);
    let secrets = store.server_secrets().expect("secrets").server_secret;
    store.set_raw_row_for_test("identity", b"\x00not a row");
    drop(store);

    let refused = replace(&temp, true);

    assert!(matches!(refused, Err(ReplaceKeyError::Meta(_))));
    let store = meta(&temp);
    assert_eq!(
        store.server_secrets().expect("secrets").server_secret,
        secrets
    );
    assert!(store.identity_state().is_err());
}

#[test]
fn the_command_line_names_jack_public_key() {
    let cli = Cli::try_parse_from([
        "shamir-server",
        "--config",
        "server.ktav",
        "jack-public-key",
    ])
    .expect("parse");

    assert!(matches!(cli.command, Some(Subcmd::JackPublicKey)));
}

#[test]
fn the_command_line_names_the_command() {
    let cli = Cli::try_parse_from([
        "shamir-server",
        "--config",
        "server.ktav",
        "replace-server-key",
    ])
    .expect("parse");

    assert!(matches!(
        cli.command,
        Some(Subcmd::ReplaceServerKey { yes: false, ref actor }) if actor == "operator"
    ));
}
