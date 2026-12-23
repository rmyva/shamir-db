//! The direct [`QueryValue`] conversions agree with the MessagePack round trip
//! they replaced, so stored values keep their bytes.

use serde::{Deserialize, Serialize};

use crate::codecs::basic::{from_query_value, to_query_value};
use crate::types::value::QueryValue;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Pull,
    ReadWrite,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Scope {
    db: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    direction: Direction,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum State {
    Installing(Scope),
    Idle,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Receipt {
    lineage: [u8; 16],
    epoch: u64,
    offset: i64,
    ratio: f64,
    flag: bool,
    absent: Option<u32>,
    scopes: Vec<Scope>,
    states: Vec<State>,
}

fn scope(repo: Option<&str>, direction: Direction) -> Scope {
    Scope {
        db: "app".to_string(),
        repo: repo.map(str::to_string),
        direction,
    }
}

fn receipt(epoch: u64) -> Receipt {
    Receipt {
        lineage: [7; 16],
        epoch,
        offset: -3,
        ratio: 0.5,
        flag: true,
        absent: None,
        scopes: vec![
            scope(None, Direction::Pull),
            scope(Some("main"), Direction::ReadWrite),
        ],
        states: vec![
            State::Installing(scope(Some("main"), Direction::Pull)),
            State::Idle,
        ],
    }
}

/// The replaced path: the stored bytes of the value, decoded as a tree.
fn round_trip<T: Serialize + ?Sized>(value: &T) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(value).expect("encode");
    rmp_serde::from_slice(&bytes).expect("decode")
}

/// Map equality ignores order, so compare the encoded bytes.
fn bytes(value: &QueryValue) -> Vec<u8> {
    rmp_serde::to_vec_named(value).expect("encode tree")
}

#[test]
fn to_query_value_builds_the_tree_of_the_round_trip() {
    for epoch in [0, 1, i64::MAX as u64, u64::MAX] {
        let value = receipt(epoch);
        let tree = to_query_value(&value).expect("direct conversion");
        assert_eq!(bytes(&tree), bytes(&round_trip(&value)), "epoch {epoch}");
    }
}

#[test]
fn from_query_value_reads_what_the_round_trip_read() {
    let value = receipt(9);
    let stored = round_trip(&value);
    assert_eq!(
        from_query_value::<Receipt>(&stored).expect("direct read"),
        value
    );

    let empty = QueryValue::Map(Default::default());
    assert!(from_query_value::<Scope>(&empty).is_err());
    let replaced = rmp_serde::from_slice::<Scope>(&bytes(&empty));
    assert!(replaced.is_err());
}

#[test]
fn a_stored_scope_list_keeps_its_bytes() {
    let tree = to_query_value(&vec![scope(None, Direction::Pull)]).expect("direct conversion");
    let expected: &[u8] = &[
        0x91, 0x82, 0xa2, b'd', b'b', 0xa3, b'a', b'p', b'p', 0xa9, b'd', b'i', b'r', b'e', b'c',
        b't', b'i', b'o', b'n', 0xa4, b'p', b'u', b'l', b'l',
    ];
    assert_eq!(bytes(&tree), expected);
}
