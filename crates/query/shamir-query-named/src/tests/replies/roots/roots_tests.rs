//! Every root of a reply in names.

use super::answers::roots;
use crate::tables::tables;

#[test]
fn every_root_in_names() {
    for answer in roots() {
        answer.check();
    }
}

/// Each variant of `DbResponse` is the reply of some case.
#[test]
fn every_root_has_a_case() {
    let covered: Vec<u64> = roots()
        .iter()
        // A unit root is its bare number, any other a map with one key.
        .map(|answer| match answer.reply.as_slice() {
            [0x81, number, ..] | [number] => u64::from(*number),
            other => panic!("{}: {other:?}", answer.name),
        })
        .collect();
    for variant in &tables()
        .unwrap()
        .enumeration("DbResponse")
        .unwrap()
        .variants
    {
        assert!(
            covered.contains(&variant.id),
            "DbResponse::{} has no case",
            variant.name
        );
    }
}
