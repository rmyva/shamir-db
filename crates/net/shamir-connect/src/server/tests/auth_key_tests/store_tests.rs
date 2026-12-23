use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use zeroize::Zeroizing;

use crate::common::admit::ACTIVE_WINDOW_NS;
use crate::common::credential::{HolderSigner, HolderVerifier};
use crate::common::handle::{Generation, SessionHandle, SessionIdentity};
use crate::common::time::ns;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::server::family::cell::Detach;
use crate::server::family::error::FamilyError;
use crate::server::family::snapshot::{
    FamilyLimits, NewFamily, MAX_ADMISSIONS_PER_FAMILY, MAX_FAMILIES_PER_NODE,
    MAX_FAMILIES_PER_USER, SESSION_ABSOLUTE_TTL_NS, SESSION_IDLE_TTL_NS,
};
use crate::server::family::store::SessionFamilyStore;

const NOW: u64 = 1_000_000;

fn profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

fn mac_holder() -> HolderVerifier {
    HolderSigner::Mac(Zeroizing::new([0x41; 32])).verifying()
}

fn new_family(user_id_byte: u8) -> NewFamily {
    NewFamily {
        user_id: [user_id_byte; 16],
        credential_id: format!("kid-{user_id_byte}"),
        credential_epoch: 1,
        audience: "shamir-db".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile(),
        holder: mac_holder(),
    }
}

#[test]
fn open_and_admit_happy_path() {
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert_eq!(store.family_count(), 1);
    assert_eq!(store.user_family_count(&[0x01; 16]), 1);
    assert_eq!(opened.generation, Generation::INITIAL);
    assert_eq!(opened.generation.as_u64(), 1);

    let permit = store.admit(&opened.handle, NOW + 1).unwrap();
    assert_eq!(permit.handle(), opened.handle);
    assert_eq!(permit.internal_identity(), opened.internal_identity);
    assert_eq!(permit.generation(), opened.generation);
    assert_eq!(store.active_admissions(&opened.internal_identity), 1);
    drop(permit);
    assert_eq!(store.active_admissions(&opened.internal_identity), 0);

    let permit = store.admit(&opened.handle, NOW + 1).unwrap();
    assert_eq!(store.active_admissions(&opened.internal_identity), 1);
    drop(permit);

    let snapshot = store.snapshot_for_handle(&opened.handle).unwrap();
    assert_eq!(snapshot.handle_digest, opened.handle.digest());
}

#[test]
fn unknown_handle_is_rejected_without_side_effects() {
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let stolen = SessionHandle::from_bytes([0x99; 32]);
    assert!(matches!(
        store.admit(&stolen, NOW + 1),
        Err(FamilyError::UnknownHandle)
    ));
    assert_eq!(store.active_admissions(&opened.internal_identity), 0);
    assert_eq!(store.family_count(), 1);
}

#[test]
fn per_user_family_cap_enforced() {
    let store = SessionFamilyStore::new();
    for _ in 0..MAX_FAMILIES_PER_USER {
        store.open_family(new_family(0x07), NOW).unwrap();
    }
    assert_eq!(store.family_count(), MAX_FAMILIES_PER_USER);
    assert_eq!(store.user_family_count(&[0x07; 16]), MAX_FAMILIES_PER_USER);
    assert!(matches!(
        store.open_family(new_family(0x07), NOW),
        Err(FamilyError::UserLimitReached)
    ));
    assert_eq!(store.family_count(), MAX_FAMILIES_PER_USER);
    assert_eq!(store.user_family_count(&[0x07; 16]), MAX_FAMILIES_PER_USER);
    assert!(store.open_family(new_family(0x08), NOW).is_ok());
}

#[test]
fn full_user_cap_evicts_the_least_recently_active_idle_family() {
    let store = SessionFamilyStore::new();
    let opened: Vec<_> = (0..MAX_FAMILIES_PER_USER)
        .map(|_| store.open_family(new_family(0x07), NOW).unwrap())
        .collect();
    // Everything except the third family is used again later.
    let later = NOW + ACTIVE_WINDOW_NS;
    for (index, family) in opened.iter().enumerate() {
        if index != 2 {
            store
                .note_user_activity(&family.handle, NOW + 1 + index as u64)
                .unwrap();
        }
    }

    let newest = store.open_family(new_family(0x07), later).unwrap();
    assert_eq!(newest.evicted, vec![opened[2].internal_identity]);
    assert_eq!(store.user_family_count(&[0x07; 16]), MAX_FAMILIES_PER_USER);
    assert_eq!(store.family_count(), MAX_FAMILIES_PER_USER);
    assert!(store.snapshot_for_handle(&opened[2].handle).is_none());
    assert!(store.snapshot_for_handle(&newest.handle).is_some());

    // The rest were active less than a window ago: nothing to evict.
    assert!(matches!(
        store.open_family(new_family(0x07), later),
        Err(FamilyError::UserLimitReached)
    ));
}

#[test]
fn family_with_a_running_request_is_not_evicted() {
    let store = SessionFamilyStore::with_limits(FamilyLimits {
        max_per_user: 1,
        ..FamilyLimits::default()
    });
    let busy = store.open_family(new_family(0x07), NOW).unwrap();
    let permit = store.admit(&busy.handle, NOW).unwrap();
    let later = NOW + ACTIVE_WINDOW_NS;
    assert!(matches!(
        store.open_family(new_family(0x07), later),
        Err(FamilyError::UserLimitReached)
    ));
    drop(permit);
    assert!(store.open_family(new_family(0x07), later).is_ok());
}

#[test]
fn expired_families_never_block_a_new_login() {
    let store = SessionFamilyStore::new();
    for _ in 0..MAX_FAMILIES_PER_USER {
        store.open_family(new_family(0x07), NOW).unwrap();
    }
    let later = NOW + SESSION_IDLE_TTL_NS + 1;
    let opened = store.open_family(new_family(0x07), later).unwrap();
    assert!(opened.evicted.is_empty(), "expiry is not an eviction");
    assert_eq!(store.user_family_count(&[0x07; 16]), 1);
    assert_eq!(store.family_count(), 1);
}

#[test]
fn node_and_zero_caps_enforced_with_rollback() {
    let limits = FamilyLimits {
        max_per_node: 2,
        ..FamilyLimits::default()
    };
    let store = SessionFamilyStore::with_limits(limits);
    assert!(store.open_family(new_family(0x01), NOW).is_ok());
    assert!(store.open_family(new_family(0x02), NOW).is_ok());
    assert!(matches!(
        store.open_family(new_family(0x03), NOW),
        Err(FamilyError::NodeLimitReached)
    ));
    assert_eq!(store.family_count(), 2);

    let store = SessionFamilyStore::with_limits(FamilyLimits {
        max_per_node: 0,
        ..FamilyLimits::default()
    });
    assert!(matches!(
        store.open_family(new_family(0x01), NOW),
        Err(FamilyError::NodeLimitReached)
    ));
    assert_eq!(store.family_count(), 0);

    let store = SessionFamilyStore::with_limits(FamilyLimits {
        max_per_user: 0,
        ..FamilyLimits::default()
    });
    assert!(matches!(
        store.open_family(new_family(0x01), NOW),
        Err(FamilyError::UserLimitReached)
    ));
    assert_eq!(store.family_count(), 0);
}

#[test]
fn admission_cap_enforced_with_release_and_rejections() {
    let limits = FamilyLimits {
        max_admissions_per_family: 2,
        ..FamilyLimits::default()
    };
    let store = SessionFamilyStore::with_limits(limits);
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let first = store.admit(&opened.handle, NOW + 1).unwrap();
    let second = store.admit(&opened.handle, NOW + 1).unwrap();
    assert!(matches!(
        store.admit(&opened.handle, NOW + 1),
        Err(FamilyError::AdmissionLimitReached)
    ));
    assert_eq!(store.active_admissions(&opened.internal_identity), 2);
    drop(first);
    assert_eq!(store.active_admissions(&opened.internal_identity), 1);
    let third = store.admit(&opened.handle, NOW + 1).unwrap();
    drop(second);
    drop(third);

    let store = SessionFamilyStore::with_limits(FamilyLimits {
        max_admissions_per_family: 0,
        ..FamilyLimits::default()
    });
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert!(matches!(
        store.admit(&opened.handle, NOW + 1),
        Err(FamilyError::AdmissionLimitReached)
    ));
    assert_eq!(store.active_admissions(&opened.internal_identity), 0);

    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert!(store.revoke_family(&opened.internal_identity));
    assert!(matches!(
        store.admit(&opened.handle, NOW + 1),
        Err(FamilyError::Revoked) | Err(FamilyError::UnknownHandle)
    ));
    assert_eq!(store.active_admissions(&opened.internal_identity), 0);

    let limits = FamilyLimits {
        idle_ttl_ns: 100,
        ..FamilyLimits::default()
    };
    let store = SessionFamilyStore::with_limits(limits);
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert!(matches!(
        store.admit(&opened.handle, NOW + 101),
        Err(FamilyError::Expired)
    ));
    assert_eq!(store.active_admissions(&opened.internal_identity), 0);
}

#[test]
fn revoke_paths_remove_families_exactly_once() {
    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert!(store.revoke_family(&opened.internal_identity));
    assert_eq!(store.family_count(), 0);
    assert_eq!(store.user_family_count(&[0x01; 16]), 0);
    assert!(matches!(
        store.admit(&opened.handle, NOW + 1),
        Err(FamilyError::UnknownHandle)
    ));
    assert!(!store.revoke_family(&opened.internal_identity));
    assert_eq!(store.family_count(), 0);

    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    assert!(store.revoke_by_handle(&opened.handle));
    assert_eq!(store.family_count(), 0);

    let store = SessionFamilyStore::new();
    store.open_family(new_family(0x01), NOW).unwrap();
    store.open_family(new_family(0x01), NOW).unwrap();
    assert_eq!(store.revoke_by_user(&[0x01; 16]), 2);
    assert_eq!(store.family_count(), 0);
    assert_eq!(store.revoke_by_user(&[0x01; 16]), 0);

    let store = SessionFamilyStore::new();
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let permit = store.admit(&opened.handle, NOW + 1).unwrap();
    assert!(store.revoke_family(&opened.internal_identity));
    assert_eq!(permit.generation(), opened.generation);
    drop(permit);
    assert_eq!(store.family_count(), 0);
}

#[test]
fn gc_expired_removes_only_expired_families() {
    let limits = FamilyLimits {
        idle_ttl_ns: 500,
        absolute_ttl_ns: 1000,
        ..FamilyLimits::default()
    };
    let store = SessionFamilyStore::with_limits(limits);
    let stale = store.open_family(new_family(0x01), NOW).unwrap();
    let fresh_created_at = NOW + 1001;
    store
        .open_family(new_family(0x02), fresh_created_at)
        .unwrap();
    assert_eq!(store.family_count(), 2);

    assert_eq!(store.gc_expired(NOW + 1001), 1);
    assert_eq!(store.family_count(), 1);
    assert!(matches!(
        store.admit(&stale.handle, NOW + 1001),
        Err(FamilyError::UnknownHandle)
    ));
    assert_eq!(store.gc_expired(NOW + 1002), 0);
    assert_eq!(store.family_count(), 1);
}

#[test]
fn family_constants_are_pinned() {
    assert_eq!(MAX_FAMILIES_PER_USER, 16);
    assert_eq!(MAX_FAMILIES_PER_NODE, 16_384);
    assert_eq!(MAX_ADMISSIONS_PER_FAMILY, 64);
    assert_eq!(SESSION_IDLE_TTL_NS, 15 * ns::MINUTE);
    assert_eq!(SESSION_ABSOLUTE_TTL_NS, 8 * ns::HOUR);
}

#[test]
fn a_full_node_still_replaces_the_users_own_idle_family() {
    let store = SessionFamilyStore::with_limits(FamilyLimits {
        max_per_user: 1,
        max_per_node: 1,
        ..FamilyLimits::default()
    });
    let first = store.open_family(new_family(0x07), NOW).unwrap();
    let second = store
        .open_family(new_family(0x07), NOW + ACTIVE_WINDOW_NS + 1)
        .unwrap();
    assert_eq!(second.evicted, vec![first.internal_identity]);
    assert_eq!(store.family_count(), 1);
    assert!(store.snapshot_for_handle(&first.handle).is_none());
}

/// A login that fails must have evicted nothing: its evicted ids would be
/// lost. Another user keeps asking for the only node slot meanwhile.
#[test]
fn a_refused_login_never_loses_an_evicted_family() {
    for round in 0..500 {
        let store = SessionFamilyStore::with_limits(FamilyLimits {
            max_per_user: 1,
            max_per_node: 1,
            ..FamilyLimits::default()
        });
        let old = store.open_family(new_family(0x07), NOW).unwrap();
        let done = AtomicBool::new(false);
        let barrier = Barrier::new(2);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                while !done.load(Ordering::Acquire) {
                    if store.open_family(new_family(0x08), NOW).is_ok() {
                        break;
                    }
                }
            });
            barrier.wait();
            let result = store.open_family(new_family(0x07), NOW + ACTIVE_WINDOW_NS + 1);
            done.store(true, Ordering::Release);
            result
        });
        match result {
            Ok(opened) => assert_eq!(opened.evicted, vec![old.internal_identity]),
            Err(error) => assert!(
                store.snapshot_for_handle(&old.handle).is_some(),
                "round {round}: {error} after the idle family was evicted"
            ),
        }
    }
}

/// Binds a connection to `handle` and records what it is told.
fn watch(store: &SessionFamilyStore, handle: &SessionHandle) -> Arc<Mutex<Vec<Detach>>> {
    let told = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&told);
    assert!(store.bind_connection(handle, move |detach| sink.lock().unwrap().push(detach)));
    told
}

/// Records the families the expiry hook is run for.
fn watch_expiry(store: &SessionFamilyStore) -> Arc<Mutex<Vec<SessionIdentity>>> {
    let expired = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&expired);
    store.set_expiry_hook(move |identity| sink.lock().unwrap().push(*identity));
    expired
}

#[test]
fn the_connection_of_an_evicted_family_is_told() {
    let store = SessionFamilyStore::with_limits(FamilyLimits {
        max_per_user: 1,
        ..FamilyLimits::default()
    });
    let expired = watch_expiry(&store);
    let first = store.open_family(new_family(0x07), NOW).unwrap();
    let told = watch(&store, &first.handle);

    let second = store
        .open_family(new_family(0x07), NOW + ACTIVE_WINDOW_NS)
        .unwrap();

    assert_eq!(second.evicted, vec![first.internal_identity]);
    assert_eq!(*told.lock().unwrap(), vec![Detach::Ended]);
    assert!(expired.lock().unwrap().is_empty(), "eviction is not expiry");
}

#[test]
fn an_expired_family_is_ended_by_the_sweep() {
    let store = SessionFamilyStore::new();
    let expired = watch_expiry(&store);
    let opened = store.open_family(new_family(0x01), NOW).unwrap();
    let told = watch(&store, &opened.handle);

    assert_eq!(store.gc_expired(NOW + SESSION_IDLE_TTL_NS + 1), 1);

    assert_eq!(*told.lock().unwrap(), vec![Detach::Ended]);
    assert_eq!(*expired.lock().unwrap(), vec![opened.internal_identity]);
}

#[test]
fn an_expired_family_is_ended_by_a_login_at_the_cap() {
    let store = SessionFamilyStore::with_limits(FamilyLimits {
        max_per_user: 1,
        ..FamilyLimits::default()
    });
    let expired = watch_expiry(&store);
    let first = store.open_family(new_family(0x07), NOW).unwrap();
    let told = watch(&store, &first.handle);

    store
        .open_family(new_family(0x07), NOW + SESSION_IDLE_TTL_NS + 1)
        .unwrap();

    assert_eq!(*told.lock().unwrap(), vec![Detach::Ended]);
    assert_eq!(*expired.lock().unwrap(), vec![first.internal_identity]);
}
