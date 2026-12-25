//! STRICT-DECODERS (#2203): the follower pull-loop's peer `events` payload
//! decoder (`loop_body/decode.rs`, step 7) must consume exactly one MessagePack
//! value spanning the whole payload. These tests mirror the production
//! call site: leader Pull event bytes use the numeric wire codec, and appended
//! bytes or named maps are refused as typed `ReplError::Decode` errors.

use bytes::Bytes;
use shamir_db::engine::tx::{ChangeOp, ChangelogEvent, RecordChange, ReplicatedEvent};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp as WireChangeOp, ReplicatedEvent as WireEvent,
    ReplicatedRecordChange as WireChange,
};
use shamir_types::access::Actor;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::loop_body::decode_events_strict;

/// One producer-valid `ReplicatedEvent`, encoded with the same wire codec
/// the leader transport uses.
fn producer_valid_events_bytes() -> Vec<u8> {
    let event = ReplicatedEvent {
        event: ChangelogEvent {
            repo: "repo".to_owned(),
            commit_version: 7,
            tx_id: 3,
            actor: Actor::User(42),
            timestamp_ns: 1_000,
            changes: vec![RecordChange {
                table: "t".to_owned(),
                key: Bytes::from(vec![1, 2, 3]),
                op: ChangeOp::Put,
                value: Some(Bytes::from(vec![9])),
            }],
            table_incarnations: Vec::new(),
        },
        field_bindings: vec![(17, "field".to_owned())],
    };
    let wire_event = WireEvent {
        repo: event.event.repo.clone(),
        commit_version: event.event.commit_version,
        tx_id: event.event.tx_id,
        actor: event.event.actor.clone(),
        timestamp_ns: event.event.timestamp_ns,
        changes: event
            .event
            .changes
            .iter()
            .map(|change| WireChange {
                table: change.table.clone(),
                key: change.key.to_vec(),
                op: match change.op {
                    ChangeOp::Put => WireChangeOp::Put,
                    ChangeOp::Delete => WireChangeOp::Delete,
                },
                value: change.value.as_ref().map(|value| value.to_vec()),
                incarnation: None,
            })
            .collect(),
        field_bindings: event.field_bindings.clone(),
        dictionary: None,
    };
    wire_encode(&[wire_event]).expect("encode producer-valid numeric events")
}

/// VALID CONTROL: the producer-valid events payload decodes successfully
/// and round-trips — strict framing changes nothing for well-formed
/// leader replies.
#[test]
fn events_decode_strict_accepts_producer_valid_payload() {
    let bytes = producer_valid_events_bytes();
    let decoded: Vec<ReplicatedEvent> =
        decode_events_strict(&bytes).expect("producer-valid payload must decode");
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].event.repo, "repo");
    assert_eq!(decoded[0].event.commit_version, 7);
    assert_eq!(decoded[0].event.changes.len(), 1);
    assert_eq!(decoded[0].event.changes[0].table, "t");
    assert_eq!(decoded[0].event.changes[0].key, Bytes::from(vec![1, 2, 3]));
    assert_eq!(
        decoded[0].event.changes[0].value,
        Some(Bytes::from(vec![9]))
    );
    assert_eq!(decoded[0].field_bindings, vec![(17, "field".to_owned())]);
}

#[test]
fn events_decode_strict_refuses_named_events() {
    let numeric_bytes = producer_valid_events_bytes();
    let named = rmp_serde::to_vec_named(&vec![WireEvent {
        repo: "repo".to_owned(),
        commit_version: 7,
        tx_id: 3,
        actor: Actor::User(42),
        timestamp_ns: 1_000,
        changes: vec![WireChange {
            table: "t".to_owned(),
            key: vec![1, 2, 3],
            op: WireChangeOp::Put,
            value: Some(vec![9]),
            incarnation: None,
        }],
        field_bindings: vec![(17, "field".to_owned())],
        dictionary: None,
    }])
    .expect("encode named refusal input");
    assert!(decode_events_strict(&numeric_bytes).is_ok());
    assert!(matches!(
        decode_events_strict(&named),
        Err(ReplError::Decode(_))
    ));
}

/// HOSTILE: numeric producer bytes with appended data must be refused.
#[test]
fn events_decode_strict_refuses_appended_bytes() {
    let mut hostile = producer_valid_events_bytes();
    hostile.extend_from_slice(&[0xC0]);
    let decoded = decode_events_strict(&hostile[..hostile.len() - 1])
        .expect("the producer-valid prefix must decode");
    assert_eq!(decoded.len(), 1);

    assert!(matches!(
        decode_events_strict(&hostile),
        Err(ReplError::Decode(_))
    ));
}
