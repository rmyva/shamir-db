//! #2618 regression: the shared numeric vector for the schema-receipt
//! `default` expression carries the CANONICAL Rust encoding, derived from a
//! typed value — never from the bytes under test. The canonical bytes are
//! the encoder output for a `DescribeTableReceipt` whose first rule's
//! `default` is the `QueryRef` value; the tolerant sample is that canonical
//! frame with exactly one unknown member (`9: nil` inside the `RefStep`
//! map) injected.

use crate::read::filter::FilterValue;
use crate::read::receipts::TypedReplyDto;
use crate::read::{OpSlot, RefStep};
use crate::wire::codec::{wire_decode, wire_encode};

const VECTORS_JSON: &str =
    include_str!("../../../../wire/tests/wire_dictionary/vectors/numeric_vectors.json");
const VECTOR_NAME: &str = "typed-reply-describe-table-default-nested-unknown-member";

fn vector_hex(name: &str, field: &str) -> Vec<u8> {
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(VECTORS_JSON).expect("numeric vector rows");
    let row = rows
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("vector {name} is missing"));
    let hex = row[field].as_str().unwrap_or_else(|| panic!("`{field}`"));
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("lowercase hex"))
        .collect()
}

fn describe_table_fixture() -> crate::read::receipts::DescribeTableReceipt {
    let canonical = vector_hex("typed-reply-describe-table-full", "hex");
    match wire_decode::<TypedReplyDto>(&canonical).expect("fixture decode") {
        TypedReplyDto::DescribeTable(receipt) => receipt,
        _ => panic!("the fixture must decode as the describe-table reply"),
    }
}

#[test]
fn canonical_is_the_encoder_output_of_the_typed_fixture() {
    let mut receipt = describe_table_fixture();
    let rule = &mut receipt.schema[0];
    rule.constraints.default = Some(FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(5),
            steps: Vec::new(),
        },
    });
    assert_eq!(
        wire_encode(&TypedReplyDto::DescribeTable(receipt)).expect("re-encode"),
        vector_hex(VECTOR_NAME, "canonicalHex"),
        "canonicalHex must be the exact encoder output for the typed fixture"
    );
}

#[test]
fn the_tolerant_sample_is_canonical_plus_one_injected_member() {
    let canonical = vector_hex(VECTOR_NAME, "canonicalHex");
    // member 12 (`default`), the `QueryRef` tag map and the `RefStep`
    // `{0: 5, 1: []}` payload: the single slot the extension rides in.
    let needle: &[u8] = &[0x0c, 0x81, 0x08, 0x82, 0x00, 0x05, 0x01, 0x90];
    let injected: &[u8] = &[0x0c, 0x81, 0x08, 0x83, 0x00, 0x05, 0x01, 0x90, 0x09, 0xc0];
    assert_eq!(
        canonical
            .windows(needle.len())
            .filter(|window| *window == needle)
            .count(),
        1,
        "the query-reference slot must occur exactly once"
    );
    let start = canonical
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("query-reference slot");
    let mut spliced = canonical.clone();
    spliced.splice(start..start + needle.len(), injected.iter().copied());
    assert_eq!(
        spliced,
        vector_hex(VECTOR_NAME, "hex"),
        "the tolerant sample differs by exactly the one injected member"
    );
}
