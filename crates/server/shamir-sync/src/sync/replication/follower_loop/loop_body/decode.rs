//! Strict decoding of one numeric Pull event payload.

use shamir_connect::common::msgpack_extent;
use shamir_db::engine::tx::{ChangelogEvent, RecordChange, ReplicatedEvent};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp as WireChangeOp, ReplicatedEvent as WireReplicatedEvent,
};

use crate::replication::error::ReplError;

/// Decode exactly one numeric Pull event payload and preserve loop refusal.
pub(in crate::sync::replication::follower_loop) fn decode_events_strict(
    bytes: &[u8],
) -> Result<Vec<ReplicatedEvent>, ReplError> {
    if msgpack_extent::depth_exceeds(bytes, msgpack_extent::DEFAULT_MAX_INPUT, MAX_RAW_WIRE_DEPTH) {
        return Err(ReplError::Decode(
            "replication event nesting exceeds wire depth limit".into(),
        ));
    }
    let wire_events: Vec<WireReplicatedEvent> =
        wire_decode(bytes).map_err(|error| ReplError::Decode(error.to_string()))?;
    wire_events
        .into_iter()
        .map(|event| -> Result<ReplicatedEvent, ReplError> {
            let table_incarnations = event.table_incarnations().ok_or_else(|| {
                ReplError::Decode("one table with two incarnations in an event".into())
            })?;
            Ok(ReplicatedEvent {
                event: ChangelogEvent {
                    repo: event.repo,
                    commit_version: event.commit_version,
                    tx_id: event.tx_id,
                    actor: event.actor,
                    timestamp_ns: event.timestamp_ns,
                    changes: event
                        .changes
                        .into_iter()
                        .map(|change| RecordChange {
                            table: change.table,
                            key: bytes::Bytes::from(change.key),
                            op: match change.op {
                                WireChangeOp::Put => shamir_db::engine::tx::ChangeOp::Put,
                                WireChangeOp::Delete => shamir_db::engine::tx::ChangeOp::Delete,
                            },
                            value: change.value.map(bytes::Bytes::from),
                        })
                        .collect(),
                    table_incarnations,
                },
                field_bindings: event.field_bindings,
            })
        })
        .collect()
}
