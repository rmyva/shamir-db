//! The replies of all roots. Where the wire dictionary has a shared vector,
//! its bytes are the reply; the others are written by the codec of the server.

use shamir_query_types::wire::DbResponse;
use shamir_types::types::record_id::RecordId;

use super::batches::{batches, grants, rows, transactions};
use super::replication::replication;
use super::simple::{observed, sessions, shared_roots};
use super::states::{activity, states};
use crate::tests::replies::support::{encoded, object, vector, Answer};

pub(super) const PING: &str = r#"{"op": "ping"}"#;

const ID: &str = "8C2kCzsB2fJy9MiZos1mS";

pub(super) fn id() -> RecordId {
    ID.parse().unwrap()
}

/// A reply that says everything itself.
pub(super) fn plain(name: &'static str, reply: Vec<u8>, expected: &str) -> Answer {
    Answer {
        name,
        request: PING.to_owned(),
        reply,
        expected: object(expected),
    }
}

/// The reply a shared vector holds.
pub(super) fn shared(name: &'static str, expected: &str) -> Answer {
    plain(name, vector(name), expected)
}

pub(super) fn written(name: &'static str, reply: &DbResponse, expected: &str) -> Answer {
    plain(name, encoded(reply), expected)
}

pub(in crate::tests) fn roots() -> Vec<Answer> {
    [
        shared_roots(),
        sessions(),
        observed(),
        batches(),
        grants(),
        rows(),
        transactions(),
        states(),
        activity(),
        replication(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
