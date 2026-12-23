//! How one wait of `data watch` ends.

use std::future::pending;
use std::time::Duration;

use super::waited;
use crate::shell::output::ShellError;

#[tokio::test]
async fn a_stream_that_ends_is_a_lost_connection_and_a_deadline_is_not() {
    let elapsed = tokio::time::timeout(Duration::ZERO, pending::<Option<u8>>()).await;
    assert_eq!(waited(elapsed), Ok(None));
    assert_eq!(waited(Ok(Some(1u8))), Ok(Some(1)));
    assert_eq!(waited::<u8>(Ok(None)), Err(ShellError::ConnectionLost));
    assert_eq!(ShellError::ConnectionLost.exit(), 2);
    assert!(ShellError::ConnectionLost.message().contains("lost"));
}
