//! A long operation has no deadline; every other command keeps the 60 s one.

use std::time::Duration;

use shamir_types::types::record_id::RecordId;

use super::bounded;
use crate::shell::commands::manage::{plan_migration, MigrationStep};
use crate::shell::output::ShellError;

/// Ten times the request deadline; the clock is paused, so nothing waits.
async fn slow() -> Result<(), ShellError> {
    tokio::time::sleep(Duration::from_secs(600)).await;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn only_a_long_operation_outlives_the_request_deadline() {
    assert_eq!(bounded(true, slow()).await, Ok(()));
    assert_eq!(bounded(false, slow()).await, Err(ShellError::Timeout));
}

#[test]
fn a_migration_is_long_when_it_is_applied() {
    let identity = RecordId::new().to_string();
    let long = |step| {
        let plan = plan_migration(step, &identity, None, true, false);
        plan.is_ok_and(|plan| plan.work.is_long())
    };
    assert!(long(MigrationStep::Apply));
    assert!(!long(MigrationStep::Status));
    assert!(!long(MigrationStep::Plan));
}
