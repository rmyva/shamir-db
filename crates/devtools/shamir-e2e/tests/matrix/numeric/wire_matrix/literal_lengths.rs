//! Second, independent recount of every hand-built wire literal of the
//! numeric legs: plain length assertions, separate from the documented
//! construction recount that sits next to each literal in `common.rs`.

use crate::common::{
    named_error_invalid_request, INVALID_NUMERIC, NAMED_PING, NAMED_PONG, NUM_PING, NUM_PONG,
    UNCLASSIFIABLE,
};

#[test]
fn hand_built_literals_have_the_documented_lengths() {
    assert_eq!(NUM_PING.len(), 1);
    assert_eq!(NUM_PONG.len(), 1);
    assert_eq!(NAMED_PING.len(), 1 + (1 + 2) + (1 + 4));
    assert_eq!(NAMED_PING.len(), 9);
    assert_eq!(NAMED_PONG.len(), 1 + (1 + 4) + (1 + 4));
    assert_eq!(NAMED_PONG.len(), 11);
    assert_eq!(INVALID_NUMERIC.len(), 1 + 1 + 1);
    assert_eq!(INVALID_NUMERIC.len(), 3);
    assert_eq!(UNCLASSIFIABLE.len(), 1);
    assert_eq!(named_error_invalid_request().len(), 57);
}
