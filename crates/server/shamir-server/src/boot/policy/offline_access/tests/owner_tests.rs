//! Which account a root run works as. The identity switch itself needs root:
//! here it is only recorded.

use std::fs::Metadata;
use std::io;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;

use tempfile::TempDir;

use super::super::access::{AccessError, DataUse, OfflineAccess};
use super::super::data_owner::{
    choose_owner, enter_as, guard_output_as, holder, only, plan_replace, require_roots_tree, walk,
    End, Owned,
};

fn owned(uid: u32, gid: u32, mode: u32) -> Owned {
    Owned { uid, gid, mode }
}

#[test]
fn a_service_accounts_data_is_worked_on_as_that_account() {
    let service = owned(990, 991, 0o700);
    let root_dir = owned(0, 0, 0o755);

    for data_dir in [service, root_dir] {
        let owner = choose_owner(data_dir, service, service).expect("owner");
        assert_eq!(owner, Some((990, 991)));
    }
}

#[test]
fn data_that_is_roots_alone_keeps_root() {
    for dir in [owned(0, 0, 0o700), owned(0, 0, 0o775), owned(0, 5, 0o750)] {
        assert_eq!(choose_owner(dir, dir, dir).expect("owner"), None);
    }
}

#[test]
fn mixed_or_shared_ownership_is_refused() {
    let root = owned(0, 0, 0o700);
    let service = owned(990, 990, 0o700);
    let cases = [
        // users/ of root inside a directory the service account controls.
        (service, root, root),
        // A third account's users/ there.
        (service, owned(1001, 1001, 0o700), service),
        // root everywhere, but others can swap the entries.
        (owned(0, 0, 0o777), root, root),
        (owned(0, 990, 0o770), root, root),
        (root, root, service),
    ];
    for (data_dir, users, server_meta) in cases {
        let refused = choose_owner(data_dir, users, server_meta);
        assert!(
            matches!(refused, Err(AccessError::Ownership(_))),
            "{data_dir:?} {users:?} {server_meta:?}: {refused:?}"
        );
    }
}

/// With `users/` of root, everything else has to be root's alone as well, at
/// any depth, and the look is bounded.
#[test]
fn roots_data_with_another_accounts_entry_at_any_depth_is_refused() {
    let temp = TempDir::new().expect("tempdir");
    let deep = temp.path().join("a").join("b");
    std::fs::create_dir_all(&deep).expect("dirs");
    std::fs::write(deep.join("plain"), b"x").expect("file");
    // Whom entries belong to is pretended: the test is not run by root.
    let all_roots = |_: &Path, _: &Metadata| owned(0, 0, 0o700);
    require_roots_tree(temp.path(), all_roots, 8, 8).expect("all of it is root's");

    let refused = |result: Result<(), AccessError>| {
        assert!(
            matches!(result, Err(AccessError::Ownership(_))),
            "{result:?}"
        );
    };
    for foreign in [owned(990, 990, 0o700), owned(0, 0, 0o666)] {
        let owner = |path: &Path, _: &Metadata| {
            if path.ends_with("plain") {
                foreign
            } else {
                owned(0, 0, 0o700)
            }
        };
        refused(require_roots_tree(temp.path(), owner, 8, 8));
    }
    // Too deep, or too many, is refused rather than skipped.
    refused(require_roots_tree(temp.path(), all_roots, 2, 8));
    refused(require_roots_tree(temp.path(), all_roots, 8, 2));
}

#[test]
fn only_root_or_the_chosen_account_may_lie_above_the_data() {
    let root = owned(0, 0, 0o755);
    let service = owned(990, 991, 0o755);

    only(Some((990, 991)), &[root, service], false).expect("its own");
    only(Some((990, 991)), &[root, root], false).expect("roots");
    only(None, &[root, owned(0, 0, 0o1777)], false).expect("sticky keeps what is there");
    for work_as in [None, Some((1001, 1001))] {
        assert!(matches!(
            only(work_as, &[root, service], false),
            Err(AccessError::Ownership(_))
        ));
    }
}

#[test]
fn the_account_above_a_directory_holds_it() {
    let root = owned(0, 0, 0o755);
    let sticky = owned(0, 0, 0o1777);
    let service = owned(990, 991, 0o755);

    assert_eq!(holder(&[root, root], true).expect("roots"), None);
    for chain in [[root, service, root], [sticky, service, service]] {
        assert_eq!(holder(&chain, true).expect("held"), Some((990, 991)));
    }
    let refused = [
        vec![root, service, owned(1001, 1001, 0o755)],
        vec![root, owned(0, 0, 0o777), root],
        // Sticky, but the names to come are anyone's.
        vec![root, sticky],
    ];
    for chain in refused {
        assert!(
            matches!(holder(&chain, true), Err(AccessError::Ownership(_))),
            "{chain:?}"
        );
    }
}

#[test]
fn a_swapped_in_directory_is_built_or_handed_to_the_data_owner() {
    let service = Some((990, 991));
    let other = Some((1001, 1001));

    assert_eq!(plan_replace(None, service).expect("root"), (None, service));
    assert_eq!(plan_replace(None, None).expect("root"), (None, None));
    for data in [service, None] {
        let plan = plan_replace(service, data).expect("account");
        assert_eq!(plan, (service, None));
    }
    assert!(matches!(
        plan_replace(other, service),
        Err(AccessError::Ownership(_))
    ));
}

/// The owner of a fresh directory: whoever runs the tests.
fn myself(dir: &Path) -> Option<(u32, u32)> {
    let meta = std::fs::metadata(dir).expect("metadata");
    (meta.uid() != 0).then(|| (meta.uid(), meta.gid()))
}

/// The entry as root sees it, with the identity it would take.
fn as_root(data_use: DataUse<'_>) -> (Result<OfflineAccess, AccessError>, Option<(u32, u32)>) {
    let mut taken = None;
    let access = enter_as(data_use, 0, |uid, gid| {
        taken = Some((uid, gid));
        Ok::<_, io::Error>(())
    });
    (access, taken)
}

fn service_data() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    for name in ["users", "server_meta"] {
        std::fs::create_dir(temp.path().join(name)).expect("dir");
    }
    temp
}

#[test]
fn a_root_run_becomes_the_owner_before_it_touches_the_data() {
    let temp = service_data();
    let data = temp.path().join("data");
    let me = myself(temp.path());
    let uses = [
        DataUse::Existing(temp.path()),
        DataUse::Inside(temp.path()),
        // The directory does not exist yet: whoever holds its place.
        DataUse::Inside(&data),
        DataUse::Replace(&data),
        DataUse::Create(&data),
    ];
    for data_use in uses {
        let (access, taken) = as_root(data_use);
        access.unwrap_or_else(|e| panic!("{data_use:?}: {e}"));
        // Run by root, the data is root's and nothing is given up.
        if me.is_some() {
            assert_eq!(taken, me, "{data_use:?}");
        }
    }
}

#[test]
fn an_unprivileged_run_takes_no_identity() {
    let temp = service_data();
    let mut taken = false;
    enter_as(DataUse::Inside(temp.path()), 1000, |_, _| {
        taken = true;
        Ok(())
    })
    .expect("nothing to give up");
    assert!(!taken);
}

#[test]
fn a_linked_users_directory_is_refused_for_any_command() {
    let temp = TempDir::new().expect("tempdir");
    let elsewhere = service_data();
    symlink(elsewhere.path().join("users"), temp.path().join("users")).expect("symlink");

    let (access, taken) = as_root(DataUse::Inside(temp.path()));

    assert!(matches!(access, Err(AccessError::Link(_))), "{access:?}");
    assert_eq!(taken, None);
}

/// A restore over a link the service account planted would replace whatever
/// it points at, as root.
#[test]
fn root_does_not_follow_a_link_someone_else_planted() {
    let temp = TempDir::new().expect("tempdir");
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o755)).expect("chmod");
    if myself(temp.path()).is_none() {
        return;
    }
    let planted = temp.path().join("data");
    symlink("/usr", &planted).expect("symlink");

    let (access, taken) = as_root(DataUse::Replace(&planted));

    assert!(matches!(access, Err(AccessError::Link(_))), "{access:?}");
    assert_eq!(taken, None);
}

/// The command works on what was checked: swapping the link afterwards does
/// not change the path it got.
#[test]
fn a_root_run_hands_the_command_the_resolved_path() {
    let temp = TempDir::new().expect("tempdir");
    if myself(temp.path()).is_none() {
        return;
    }
    let data = temp.path().join("data");
    for name in ["users", "server_meta"] {
        std::fs::create_dir_all(data.join(name)).expect("dir");
    }
    let outer = TempDir::new().expect("tempdir");
    let link = outer.path().join("data");
    symlink(&data, &link).expect("symlink");
    let real = std::fs::canonicalize(&data).expect("canonical");

    for data_use in [
        DataUse::Existing(&link),
        DataUse::Inside(&link),
        DataUse::Replace(&link),
    ] {
        let (access, _) = as_root(data_use);
        let access = access.unwrap_or_else(|e| panic!("{data_use:?}: {e}"));
        assert_eq!(access.path(), Some(real.as_path()), "{data_use:?}");
    }
}

#[test]
fn a_walk_keeps_every_link_and_ends_free_of_them() {
    let temp = TempDir::new().expect("tempdir");
    let real = std::fs::canonicalize(temp.path()).expect("canonical");
    std::fs::create_dir_all(real.join("a/data")).expect("dirs");
    symlink("a", real.join("b")).expect("relative link");
    symlink(real.join("b"), real.join("c")).expect("absolute link");

    let walked = walk(&real.join("c/data/../data")).expect("walk");
    assert_eq!(walked.path, real.join("a/data"));
    assert_eq!(walked.end, End::Dir);
    assert_eq!(walked.links.len(), 2);

    let walked = walk(&real.join("c/new/data")).expect("walk");
    assert_eq!(walked.path, real.join("a/new/data"));
    assert_eq!(walked.end, End::Missing);

    symlink("loop", real.join("loop")).expect("link to itself");
    assert!(matches!(
        walk(&real.join("loop")),
        Err(AccessError::Link(_))
    ));
}

/// `backup` of root's own data stays root and creates its destination only
/// where nobody else can change the way.
#[test]
fn a_run_that_stays_root_checks_where_it_writes() {
    let temp = TempDir::new().expect("tempdir");
    if myself(temp.path()).is_none() {
        return;
    }
    let mine = temp.path().join("out");

    let mut access = OfflineAccess::default();
    let refused = guard_output_as(&mut access, &mine, 0);
    assert!(
        matches!(refused, Err(AccessError::Ownership(_))),
        "{refused:?}"
    );

    guard_output_as(&mut access, Path::new("/usr/shamir-absent-out"), 0).expect("root's way");
    assert!(access.output().is_some());

    let mut unprivileged = OfflineAccess::default();
    guard_output_as(&mut unprivileged, &mine, 1000).expect("its own rights");
    assert!(unprivileged.output().is_none());
}
