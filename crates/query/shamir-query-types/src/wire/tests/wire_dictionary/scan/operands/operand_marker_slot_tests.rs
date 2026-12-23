//! Behavioral proofs for the operand-slot classification at the REAL serde
//! DTO boundary: a marker-shaped `QueryValue` map held by a
//! Literal-classified member stays DATA, and the numeric binding form
//! `{12: {0: slot}}` is GRAMMAR when decoded through an
//! Executable-classified DTO. `InsertedRecord` (whose `fields` member is a
//! `QueryValue`) has no wire form, so no frame can turn its literal into
//! grammar; `ConstraintsDto` (whose `default` member is an
//! `Option<FilterValue>`) decodes through its ACTUAL `Deserialize` path.
//! These are serde DTO boundary tests, the documented exception to the
//! query-builder rule.

use serde_json::json;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use super::operand_registry::{operand_registry, SlotClass};
use crate::admin::ConstraintsDto;
use crate::filter::FilterValue;
use crate::ops::write::InsertedRecord;

/// A marker-shaped literal in `InsertedRecord.fields` and the numeric
/// binding form `{12: {0: slot}}` decoded through an Executable-classified
/// edge (`ConstraintsDto.default`).
///
/// LITERAL SLOT: `InsertedRecord` refuses every serde frame, and a marker
/// held by its `fields` member reads back unchanged as ordinary map data —
/// nothing converts it into filter grammar.
///
/// EXECUTABLE SLOT: the numeric binding form `{12: {0: slot}}` arriving at
/// `ConstraintsDto.default`, decoded through the real `ConstraintsDto` DTO
/// `Deserialize` path, is routed into the existing hand-written
/// `FilterValue` decoder, which returns its grammar variant
/// (`FilterValue::Param`) — the binding becomes grammar, not data. Named
/// parameter maps (`{"$param": ...}`) are refused on the executable side:
/// named parameter references are local-only.
///
/// NOTE (O8 eligibility): standalone `$ref` is literal user data, while a
/// `$ref` inside the args of a `$fn` is retained by the client and resolved
/// against the source record by the table layer. The write-slot numeric codec
/// represents that contextual composite as grammar, but ordinary DTO fields
/// remain literal `QueryValue`s.
#[test]
fn literal_slot_keeps_marker_as_data_and_executable_slot_decodes_grammar() {
    assert_eq!(
        operand_registry().get("InsertedRecord.fields"),
        Some(&SlotClass::Literal),
        "registry must classify the returned-record-fields edge as a literal slot"
    );
    assert_eq!(
        operand_registry().get("ConstraintsDto.default"),
        Some(&SlotClass::Executable),
        "registry must classify the constraint-default edge as an executable slot"
    );
    let marker = json!({
        "$param": "p1",
    });
    // LITERAL SLOT: no frame decodes into the DTO, a held marker stays data.
    let refusal = serde_json::from_value::<InsertedRecord>(marker.clone())
        .expect_err("InsertedRecord has no wire representation");
    assert!(
        refusal
            .to_string()
            .contains("InsertedRecord requires numeric wire encoding"),
        "unexpected InsertedRecord refusal: {refusal}"
    );
    let record = InsertedRecord {
        id: None,
        fields: mpack!({ "$param": "p1" }),
    };
    assert_eq!(
        record.get_value_owned("$param"),
        Some(QueryValue::Str("p1".to_owned())),
        "the marker key and its value must survive as ordinary map data"
    );
    // EXECUTABLE SLOT decode: the numeric binding form through the same
    // DTO path; the named `$param` marker is refused there.
    let bytes = [0x81, 0x09, 0x81, 0x0c, 0x81, 0x00, 0x01];
    let dto: ConstraintsDto = crate::wire::codec::wire_decode(&bytes)
        .expect("numeric binding frame decodes through the ConstraintsDto DTO");
    let encoded =
        crate::wire::codec::wire_encode(&dto).expect("ConstraintsDto numeric binding encodes");
    assert_eq!(
        encoded, bytes,
        "hand-derived ConstraintsDto member 12 frame"
    );
    // DTO field state: only `default` was sent; every other member stays at
    // its serde default.
    assert!(
        dto.required.is_none(),
        "unset constraint members must stay None"
    );
    assert!(
        dto.one_of.is_none(),
        "unset constraint members must stay None"
    );
    match dto.default {
        Some(FilterValue::Param { slot }) => assert_eq!(slot, crate::read::BindingSlot(1)),
        other => panic!("numeric binding map must decode through ConstraintsDto as FilterValue::Param, got {other:?}"),
    }
    // Member 9 (`default`) carrying the named marker map instead.
    let mut named = vec![0x81, 0x09];
    named.extend(rmp_serde::to_vec_named(&marker).expect("named marker stimulus"));
    assert!(
        crate::wire::codec::wire_decode::<ConstraintsDto>(&named).is_err(),
        "named parameter maps are refused on executable slots"
    );
}
