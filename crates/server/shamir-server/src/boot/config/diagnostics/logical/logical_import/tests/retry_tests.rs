use std::collections::BTreeMap;
use std::fs;

use shamir_server_security::user_directory::FjallUserDirectory;

use crate::boot::config::diagnostics::logical::logical_import::driver::validate_stage_identities;

#[test]
fn staged_user_owner_lookup_checks_persisted_disabled_identity() {
    let temp = tempfile::tempdir().unwrap();
    let user_dir = FjallUserDirectory::open(temp.path().join("users")).unwrap();
    let user_id = user_dir
        .insert_disabled_import("alice".to_owned(), None)
        .unwrap();
    drop(user_dir);

    let expected = BTreeMap::from([("alice".to_owned(), shamir_db::access::principal64(user_id))]);
    assert!(validate_stage_identities(temp.path(), &expected).is_ok());
    assert!(
        validate_stage_identities(temp.path(), &BTreeMap::from([("alice".to_owned(), 0)])).is_err()
    );

    let missing = tempfile::tempdir().unwrap();
    fs::create_dir(missing.path().join("users")).unwrap();
    assert!(validate_stage_identities(missing.path(), &expected).is_err());
}
