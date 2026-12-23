//! Forward-epoch policy tests: production constants, explicit future
//! policy refusing older stamps, and the compiled policy refusing newer
//! stamps — all without touching the data directory.

use crate::format_stamp::check::{check_data_dir, StampMode};
use crate::format_stamp::io::IgnoreSet;
use crate::format_stamp::model::{
    EpochPolicy, StampError, BASE_FORMAT_EPOCH, CURRENT_FORMAT_EPOCH,
};

use crate::format_stamp::tests::support::stamp_fixture::{
    add_lock, temp_dir, write_stamp_with_epoch, DirSnapshot,
};

#[test]
fn production_epoch_constants_are_base_level() {
    assert_eq!(CURRENT_FORMAT_EPOCH, 1, "production current epoch");
    assert_eq!(BASE_FORMAT_EPOCH, 1, "production base epoch");
    let policy = EpochPolicy::compiled();
    assert_eq!(policy.current, CURRENT_FORMAT_EPOCH);
    assert_eq!(policy.base, BASE_FORMAT_EPOCH);
}

#[test]
fn explicit_future_policy_refuses_older_stamp_unchanged() {
    let dir = temp_dir();
    add_lock(dir.path());
    write_stamp_with_epoch(dir.path(), 1);
    let before = DirSnapshot::take(dir.path());
    let err = check_data_dir(
        dir.path(),
        StampMode::Writer,
        &IgnoreSet::none(),
        &EpochPolicy::new(2, 1),
    )
    .expect_err("an epoch-1 stamp must be refused by an epoch-2 policy");
    assert!(
        matches!(
            err,
            StampError::OlderEpoch {
                found: 1,
                current: 2,
                ..
            }
        ),
        "got {err}"
    );
    before.assert_unchanged(dir.path());
}

#[test]
fn compiled_policy_refuses_newer_stamp_unchanged() {
    let dir = temp_dir();
    add_lock(dir.path());
    write_stamp_with_epoch(dir.path(), 2);
    let before = DirSnapshot::take(dir.path());
    let err = check_data_dir(
        dir.path(),
        StampMode::Writer,
        &IgnoreSet::none(),
        &EpochPolicy::compiled(),
    )
    .expect_err("an epoch-2 stamp must be refused by the compiled policy");
    assert!(
        matches!(
            err,
            StampError::NewerEpoch {
                found: 2,
                supported: 1,
                ..
            }
        ),
        "got {err}"
    );
    before.assert_unchanged(dir.path());
}
