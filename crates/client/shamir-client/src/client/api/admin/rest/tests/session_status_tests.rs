//! What a refusing HTTP status proves about a write.

use super::status_outcome;
use crate::LostOutcome;

#[test]
fn a_transient_status_from_a_proxy_proves_nothing() {
    let sent = LostOutcome::Unknown;
    for status in [408, 429, 503] {
        assert_eq!(
            status_outcome(status, sent, true),
            LostOutcome::NothingApplied
        );
        assert_eq!(status_outcome(status, sent, false), sent);
    }
    assert_eq!(
        status_outcome(401, sent, false),
        LostOutcome::NothingApplied
    );
    assert_eq!(status_outcome(500, sent, true), sent);
}
