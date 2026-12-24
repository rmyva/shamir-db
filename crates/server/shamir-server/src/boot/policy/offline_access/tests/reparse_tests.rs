//! Windows: an elevated command refuses a reparse point at any depth.

use std::path::Path;
use std::process::Command;

use shamir_private_dir::{AccessEntry, EntryKind, ObjectAccess};
use tempfile::TempDir;

use super::super::access::{AccessError, DataUse, OfflineAccess};
use super::super::reparse::{enter_as, guard_output_as, writable};

/// Only this user, Administrators and SYSTEM, whatever the temp folder of
/// the machine grants.
fn restrict(dir: &Path) {
    let me = std::env::var("USERNAME").expect("USERNAME");
    let status = Command::new("icacls")
        .arg(dir)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("{me}:(OI)(CI)F"))
        .args(["/grant:r", "*S-1-5-32-544:(OI)(CI)F"])
        .args(["/grant:r", "*S-1-5-18:(OI)(CI)F"])
        .status()
        .expect("icacls");
    assert!(status.success());
}

/// `Everyone` may modify.
fn open_to_everyone(dir: &Path) {
    let status = Command::new("icacls")
        .arg(dir)
        .args(["/grant", "*S-1-1-0:(OI)(CI)M"])
        .status()
        .expect("icacls");
    assert!(status.success());
}

fn junction(target: &Path, link: &Path) {
    let status = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink");
    assert!(status.success());
}

fn data_dir() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    for name in ["users/a", "server_meta", "shamir_db_meta.redb/a"] {
        std::fs::create_dir_all(temp.path().join(name)).expect("dir");
    }
    temp
}

#[test]
fn a_nested_reparse_point_is_refused_for_an_elevated_caller_only() {
    for store in ["users", "shamir_db_meta.redb"] {
        let temp = data_dir();
        let elsewhere = TempDir::new().expect("tempdir");
        // Component by component: `cmd` reads a `/` in a path as a switch.
        let nested = temp.path().join(store).join("a").join("link");
        junction(elsewhere.path(), &nested);

        let refused = enter_as(DataUse::Inside(temp.path()), true);
        assert!(
            matches!(refused, Err(AccessError::Link(_))),
            "{store}: {refused:?}"
        );
        enter_as(DataUse::Inside(temp.path()), false).expect("its own rights");
    }
}

#[test]
fn a_linked_target_of_a_new_data_directory_is_refused() {
    let temp = TempDir::new().expect("tempdir");
    let elsewhere = TempDir::new().expect("tempdir");
    let target = temp.path().join("data");
    junction(elsewhere.path(), &target);

    for data_use in [DataUse::Replace(&target), DataUse::Create(&target)] {
        let refused = enter_as(data_use, true);
        assert!(
            matches!(refused, Err(AccessError::Link(_))),
            "{data_use:?}: {refused:?}"
        );
    }
}

#[test]
fn a_clean_directory_is_let_in() {
    let temp = data_dir();
    restrict(temp.path());
    enter_as(DataUse::Inside(temp.path()), true).expect("no reparse point");
    enter_as(DataUse::Inside(&temp.path().join("absent")), true).expect("not created yet");
}

#[test]
fn a_junction_at_the_data_directory_itself_is_refused() {
    let temp = TempDir::new().expect("tempdir");
    let real = data_dir();
    let linked = temp.path().join("data");
    junction(real.path(), &linked);

    for data_use in [DataUse::Inside(&linked), DataUse::Existing(&linked)] {
        let refused = enter_as(data_use, true);
        assert!(
            matches!(refused, Err(AccessError::Link(_))),
            "{data_use:?}: {refused:?}"
        );
    }
}

#[test]
fn the_data_directory_stays_in_place_while_a_command_works_in_it() {
    let temp = TempDir::new().expect("tempdir");
    let data = temp.path().join("data");
    std::fs::create_dir(&data).expect("data");
    let moved = temp.path().join("moved");

    let held = enter_as(DataUse::Inside(&data), true).expect("enter");
    assert!(std::fs::rename(&data, &moved).is_err());
    drop(held);
    std::fs::rename(&data, &moved).expect("free again");
}

#[test]
fn a_data_directory_is_not_swapped_in_where_others_can_write() {
    let temp = TempDir::new().expect("tempdir");
    restrict(temp.path());
    let parent = temp.path().join("parent");
    std::fs::create_dir(&parent).expect("parent");
    let data = parent.join("data");
    for data_use in [DataUse::Replace(&data), DataUse::Create(&data)] {
        enter_as(data_use, true).expect("nobody else can write there");
    }

    open_to_everyone(&parent);

    for data_use in [DataUse::Replace(&data), DataUse::Create(&data)] {
        let refused = enter_as(data_use, true);
        assert!(
            matches!(refused, Err(AccessError::Writable(_))),
            "{data_use:?}: {refused:?}"
        );
        enter_as(data_use, false).expect("its own rights");
    }
}

#[test]
fn an_elevated_command_writes_only_where_others_cannot() {
    let temp = TempDir::new().expect("tempdir");
    restrict(temp.path());
    let to = temp.path().join("to");
    std::fs::create_dir(&to).expect("destination");
    let guard = |path: &Path, privileged: bool| {
        guard_output_as(&mut OfflineAccess::default(), path, privileged)
    };
    guard(&to, true).expect("nobody else can write there");
    guard(&to.join("new").join("dump"), true).expect("nearest existing");

    let elsewhere = TempDir::new().expect("tempdir");
    let linked = temp.path().join("linked");
    junction(elsewhere.path(), &linked);
    let refused = guard(&linked, true);
    assert!(matches!(refused, Err(AccessError::Link(_))), "{refused:?}");

    open_to_everyone(&to);
    for path in [to.clone(), to.join("dump")] {
        let refused = guard(&path, true);
        assert!(
            matches!(refused, Err(AccessError::Writable(_))),
            "{path:?}: {refused:?}"
        );
        guard(&path, false).expect("its own rights");
    }
}

#[test]
fn an_access_entry_of_an_unknown_type_counts_as_write_access() {
    let me = "S-1-5-21-1-2-3-1000";
    let mut access = ObjectAccess {
        owner: Some(me.to_string()),
        present: true,
        protected: true,
        entries: Some(Vec::new()),
    };
    assert!(!writable(&access, me));
    access.entries = Some(vec![AccessEntry {
        kind: EntryKind::Unknown,
        flags: 0,
        mask: 0,
        sid: None,
    }]);
    assert!(writable(&access, me));
}
