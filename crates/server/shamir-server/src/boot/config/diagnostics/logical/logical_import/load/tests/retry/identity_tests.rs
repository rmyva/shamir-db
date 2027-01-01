//! Owners are checked against the accounts stored on disk.

use std::collections::BTreeMap;

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::{ActiveKeys, UserDirectory};
use shamir_connect::server::changepw::ChangePwApply;
use shamir_connect::server::user_record::UserRecord;
use shamir_db::access::principal64;
use shamir_server_security::user_directory::FjallUserDirectory;
use zeroize::Zeroizing;

use crate::boot::config::diagnostics::logical::logical_import::load::validate::validate_stage_identities;

fn refusal(data_dir: &std::path::Path, name: &str, id: u64) -> String {
    validate_stage_identities(data_dir, &BTreeMap::from([(name.to_owned(), id)]))
        .expect_err("the staged account must be refused")
        .to_string()
}

#[test]
fn staged_owner_must_be_stored_disabled_and_without_a_password() {
    let temp = tempfile::tempdir().unwrap();
    let directory = FjallUserDirectory::open(temp.path().join("users")).unwrap();
    let imported = directory
        .insert_disabled_import("imported".to_owned(), None)
        .unwrap();
    let enabled = directory
        .insert(
            "enabled".to_owned(),
            UserRecord {
                salt: [1; 16],
                stored_key: StoredKey([2; 32]),
                server_key: Zeroizing::new([3; 32]),
                kdf_params: KdfParams::DEFAULT,
                tickets_invalid_before_ns: 0,
            },
        )
        .unwrap();
    let with_password = directory
        .insert_disabled_import("with_password".to_owned(), None)
        .unwrap();
    directory
        .set_initial_password(
            "with_password",
            ChangePwApply {
                salt: [4; 16],
                stored_key: StoredKey([5; 32]),
                server_key: Zeroizing::new([6; 32]),
                kdf_params: KdfParams::DEFAULT,
            },
            ActiveKeys::Keep,
            1,
        )
        .unwrap();
    drop(directory);

    let good = BTreeMap::from([("imported".to_owned(), principal64(imported))]);
    validate_stage_identities(temp.path(), &good).unwrap();
    assert!(refusal(temp.path(), "imported", 1).contains("another user id"));
    assert!(refusal(temp.path(), "enabled", principal64(enabled)).contains("not disabled"));
    let id = principal64(with_password);
    assert!(refusal(temp.path(), "with_password", id).contains("has a password"));
    assert!(refusal(temp.path(), "absent", 1).contains("lost identity 'absent'"));
}
