//! Retry cleanup preserves the first validation cause while polling release.

use std::cell::Cell;
use std::path::PathBuf;

use crate::boot::config::diagnostics::logical::logical_import::driver::finish_retry;
use crate::boot::config::diagnostics::logical::logical_import::LogicalImportError;

#[tokio::test]
async fn cancellation_cause_survives_release_failure_and_release_is_polled() {
    let polled = Cell::new(false);
    let result = finish_retry(Err(LogicalImportError::Cancelled), async {
        polled.set(true);
        Err(vec![PathBuf::from("held")])
    })
    .await;

    assert!(polled.get(), "release future must be awaited");
    assert!(matches!(result, Err(LogicalImportError::Cancelled)));
}

#[tokio::test]
async fn validation_error_survives_release_failure_and_release_is_polled() {
    let polled = Cell::new(false);
    let result = finish_retry(
        Err(LogicalImportError::Validation("changed target".into())),
        async {
            polled.set(true);
            Err(vec![PathBuf::from("held")])
        },
    )
    .await;

    assert!(polled.get(), "release future must be awaited");
    assert!(matches!(
        result,
        Err(LogicalImportError::Validation(message)) if message == "changed target"
    ));
}
