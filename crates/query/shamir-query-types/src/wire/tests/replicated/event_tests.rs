use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::replicated::{ReplicatedChangeOp, ReplicatedEvent, ReplicatedRecordChange};
use shamir_types::access::Actor;

fn sample(actor: Actor, op: ReplicatedChangeOp) -> ReplicatedEvent {
    ReplicatedEvent {
        repo: "main".into(),
        commit_version: 9,
        tx_id: 12,
        actor,
        timestamp_ns: 77,
        changes: vec![ReplicatedRecordChange {
            table: "users".into(),
            key: vec![1, 2, 3],
            op,
            value: Some(vec![4, 5]),
            incarnation: None,
        }],
        field_bindings: vec![
            (11, "first".into()),
            (12, "second".into()),
            (13, "third".into()),
        ],
        dictionary: None,
    }
}

#[test]
fn replicated_event_numeric_variants_round_trip_and_named_maps_are_refused() {
    for event in [
        sample(Actor::System, ReplicatedChangeOp::Put),
        sample(Actor::Admin(42), ReplicatedChangeOp::Delete),
        sample(Actor::User(73), ReplicatedChangeOp::Put),
    ] {
        let numeric = wire_encode(&event).unwrap();
        assert_eq!(numeric[0], 0x87);
        assert_eq!(numeric[1], 0x00);
        assert!(numeric.windows(2).any(|window| window == [0xC4, 0x03]));
        assert_eq!(wire_decode::<ReplicatedEvent>(&numeric).unwrap(), event);
        let named = rmp_serde::to_vec_named(&event).unwrap();
        assert!(wire_decode::<ReplicatedEvent>(&named).is_err());
    }
}

/// The members of an event as a peer built before incarnations and the
/// dictionary were carried declares them: ids are declaration positions.
#[derive(serde::Deserialize)]
struct OldEvent {
    repo: String,
    commit_version: u64,
    #[serde(rename = "tx_id")]
    _tx_id: u64,
    #[serde(rename = "actor")]
    _actor: Actor,
    #[serde(rename = "timestamp_ns")]
    _timestamp_ns: u64,
    changes: Vec<OldChange>,
    #[serde(rename = "field_bindings")]
    _field_bindings: Vec<(u64, String)>,
}

#[derive(serde::Deserialize)]
struct OldChange {
    table: String,
    #[serde(rename = "key", with = "serde_bytes")]
    _key: Vec<u8>,
    #[serde(rename = "op")]
    _op: ReplicatedChangeOp,
    #[serde(rename = "value")]
    _value: Option<serde_bytes::ByteBuf>,
}

#[test]
fn identity_members_are_read_and_an_older_peer_skips_them() {
    let mut event = sample(Actor::System, ReplicatedChangeOp::Put);
    event.changes[0].incarnation = Some([7; 16]);
    event.dictionary = Some([9; 16]);
    let numeric = wire_encode(&event).unwrap();
    assert_eq!(numeric[0], 0x88);
    assert_eq!(wire_decode::<ReplicatedEvent>(&numeric).unwrap(), event);
    assert_eq!(
        event.table_incarnations(),
        Some(vec![("users".to_owned(), [7; 16])])
    );

    let old: OldEvent = wire_decode(&numeric).unwrap();
    assert_eq!((old.repo.as_str(), old.commit_version), ("main", 9));
    assert_eq!(old.changes[0].table, "users");

    let bare = sample(Actor::System, ReplicatedChangeOp::Put);
    let decoded: ReplicatedEvent = wire_decode(&wire_encode(&bare).unwrap()).unwrap();
    assert_eq!(decoded.dictionary, None);
    assert_eq!(decoded.table_incarnations(), Some(Vec::new()));

    let mut two = event.clone();
    two.changes.push(two.changes[0].clone());
    two.changes[1].incarnation = Some([8; 16]);
    assert_eq!(two.table_incarnations(), None);
}
