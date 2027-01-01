//! Failure-order and administrator-floor regressions for directory admin writes.
use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::error::Error;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::user_record::UserRecord;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::user_directory::FjallUserDirectory;

fn record() -> UserRecord {
    UserRecord {
        salt: [7; 16],
        stored_key: StoredKey([8; 32]),
        server_key: Zeroizing::new([9; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

fn directory() -> (TempDir, FjallUserDirectory) {
    let temp = TempDir::new().expect("tempdir");
    let dir = FjallUserDirectory::open(temp.path()).expect("open");
    (temp, dir)
}

fn seed_write_targets(dir: &FjallUserDirectory) -> [[u8; 16]; 5] {
    let removed = dir
        .insert_superuser("remove".into(), record())
        .expect("insert remove");
    let superuser = dir.insert("su".into(), record()).expect("insert su");
    dir.insert_superuser("keeper".into(), record())
        .expect("insert keeper");
    let replicator = dir.insert("rep".into(), record()).expect("insert rep");
    let grant = dir.insert("grant".into(), record()).expect("insert grant");
    let revoke = dir
        .insert_with_roles("revoke".into(), record(), vec!["writer".into()], None)
        .expect("insert revoke");
    [removed, superuser, replicator, grant, revoke]
}

fn encoding_error<T: std::fmt::Debug>(result: Result<T, Error>, label: &str) {
    assert!(
        matches!(result, Err(Error::Encoding(_))),
        "{label}: {result:?}"
    );
}

/// A failure before a committed batch leaves its related counters and target
/// unchanged.
#[test]
fn admin_commit_faults_do_not_apply_mutations() {
    let (_temp, dir) = directory();
    let [removed_id, ..] = seed_write_targets(&dir);

    dir.inject_commit_fault(true);
    encoding_error(dir.remove("remove"), "remove commit fault");
    encoding_error(dir.set_superuser("su", true, 10), "superuser commit fault");
    encoding_error(
        dir.set_replicator("rep", true, 10),
        "replicator commit fault",
    );
    encoding_error(dir.grant_role("grant", "writer", 10), "grant commit fault");
    encoding_error(
        dir.revoke_role("revoke", "writer", 10),
        "revoke commit fault",
    );
    dir.inject_commit_fault(false);

    assert_eq!(dir.user_id("remove"), Some(removed_id));
    assert_eq!(dir.floor_if_present(&removed_id), Some(0));
    assert_eq!(
        dir.superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(
        dir.login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    let states = dir.list_all().expect("list users");
    assert!(states
        .iter()
        .any(|(_, state)| state.username == "su" && !state.superuser));
}

/// A persist fault follows each committed admin write; cached account state
/// must track every successful commit even though the call reports the error.
#[test]
fn admin_persist_faults_keep_committed_state_and_metadata_consistent() {
    let (_temp, dir) = directory();
    let [removed_id, superuser_id, replicator_id, grant_id, revoke_id] = seed_write_targets(&dir);

    dir.inject_persist_fault(true);
    encoding_error(dir.remove("remove"), "remove persist fault");
    assert_eq!(
        dir.superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(
        dir.login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    encoding_error(dir.set_superuser("su", true, 20), "superuser persist fault");
    assert_eq!(
        dir.superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(
        dir.login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    encoding_error(
        dir.set_replicator("rep", true, 20),
        "replicator persist fault",
    );
    encoding_error(dir.grant_role("grant", "writer", 20), "grant persist fault");
    encoding_error(
        dir.revoke_role("revoke", "writer", 20),
        "revoke persist fault",
    );
    dir.inject_persist_fault(false);

    assert_eq!(dir.user_id("remove"), None);
    assert_eq!(dir.floor_if_present(&removed_id), None);
    assert_eq!(dir.floor_if_present(&superuser_id), Some(20));
    assert_eq!(dir.floor_if_present(&replicator_id), Some(20));
    assert_eq!(dir.floor_if_present(&grant_id), Some(20));
    assert_eq!(dir.floor_if_present(&revoke_id), Some(20));
    assert_eq!(
        dir.superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(
        dir.login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    let states = dir.list_all().expect("list users");
    assert!(states.iter().any(|(_, state)| {
        state.username == "su" && state.superuser && state.tickets_invalid_before_ns == 20
    }));
    assert!(states
        .iter()
        .any(|(_, state)| state.username == "rep" && state.replicator));
    assert!(states
        .iter()
        .any(|(_, state)| state.username == "grant" && state.roles == ["writer"]));
    assert!(states
        .iter()
        .any(|(_, state)| state.username == "revoke" && state.roles.is_empty()));
}

/// No-op admin requests report a fault when their mandatory durability flush fails.
#[test]
fn idempotent_admin_calls_flush_before_success() {
    let (_temp, dir) = directory();
    dir.insert("su".into(), record()).expect("insert su");
    dir.insert("rep".into(), record()).expect("insert rep");
    dir.insert_with_roles("grant".into(), record(), vec!["writer".into()], None)
        .expect("insert grant");
    dir.insert("revoke".into(), record())
        .expect("insert revoke");

    dir.inject_persist_fault(true);
    encoding_error(dir.remove("absent"), "remove absent no-op");
    encoding_error(dir.set_superuser("su", false, 10), "set_superuser no-op");
    encoding_error(dir.set_replicator("rep", false, 10), "set_replicator no-op");
    encoding_error(dir.grant_role("grant", "writer", 10), "grant_role no-op");
    encoding_error(dir.revoke_role("revoke", "writer", 10), "revoke_role no-op");
    dir.inject_persist_fault(false);
}

/// The last login-form administrator remains protected while a legacy
/// unloginable superuser exists, and the total floor still protects that legacy
/// account when it is the only remaining superuser.
#[test]
fn last_login_form_superuser_is_protected_beside_legacy_admin() {
    let (_temp, dir) = directory();
    dir.insert_superuser("Admin".into(), record())
        .expect("legacy-case admin");
    dir.insert_superuser("admin".into(), record())
        .expect("login-form admin");

    assert!(
        dir.has_superuser(),
        "overall legacy superuser floor remains"
    );
    assert!(
        dir.login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0,
        "login-form admin is counted"
    );
    assert!(
        dir.lookup_by_name("admin").is_some(),
        "login-form admin resolves"
    );
    assert!(matches!(
        dir.set_superuser("admin", false, 30),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(dir.remove("admin"), Err(Error::InvalidInput(_))));
    assert!(
        dir.has_superuser()
            && dir
                .login_form_superuser_count
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0
    );

    // Demoting the unloginable legacy account is safe while a login-form
    // superuser remains. The original overall floor still refuses removing or
    // demoting the sole remaining account afterwards.
    assert!(dir
        .set_superuser("Admin", false, 30)
        .expect("demote legacy"));
    assert!(
        dir.login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
    );
    assert_eq!(dir.superuser_names().expect("names"), ["admin"]);
    assert!(matches!(dir.remove("admin"), Err(Error::InvalidInput(_))));
    assert!(matches!(
        dir.set_superuser("admin", false, 31),
        Err(Error::InvalidInput(_))
    ));
    assert!(
        dir.has_superuser()
            && dir
                .login_form_superuser_count
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0
    );

    let (_legacy_temp, legacy_only) = directory();
    legacy_only
        .insert_superuser("Admin".into(), record())
        .expect("sole legacy admin");
    assert!(matches!(
        legacy_only.set_superuser("Admin", false, 32),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        legacy_only.remove("Admin"),
        Err(Error::InvalidInput(_))
    ));
    assert!(legacy_only.has_superuser());
    assert!(
        legacy_only
            .login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed)
            == 0
    );
}

/// Guard refusal is authoritative before persistence is attempted.
#[test]
fn last_superuser_guard_precedes_flush() {
    let (_temp, dir) = directory();
    dir.insert_superuser("admin".into(), record())
        .expect("insert sole admin");
    dir.inject_persist_fault(true);

    assert!(matches!(
        dir.set_superuser("admin", false, 40),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(
        dir.superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(
        dir.login_form_superuser_count
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert!(dir.lookup_by_name("admin").is_some());
    dir.inject_persist_fault(false);
}
