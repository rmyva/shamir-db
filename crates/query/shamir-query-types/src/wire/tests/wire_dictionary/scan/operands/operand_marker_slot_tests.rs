//! Behavioral proofs for the operand-slot classification at the REAL serde
//! DTO boundary: a marker-shaped `QueryValue` map literal is DATA when
//! decoded through a Literal-classified DTO, and the numeric binding form
//! `{12: {0: slot}}` is GRAMMAR when decoded through an
//! Executable-classified DTO. Both decodes go through the
//! ACTUAL DTO `Deserialize` paths — `InsertedRecord` (whose `fields` member
//! is a `QueryValue`) and `ConstraintsDto` (whose `default` member is an
//! `Option<FilterValue>`, decoded by the existing hand-written `FilterValue`
//! decoder) — NOT through standalone `QueryValue` decodes feeding only the
//! generic `FilterValue` helper. These are serde DTO boundary tests, the
//! documented exception to the query-builder rule.

use serde_json::json;
use shamir_types::types::value::QueryValue;

use super::operand_registry::{operand_registry, SlotClass};
use crate::admin::ConstraintsDto;
use crate::filter::FilterValue;
use crate::ops::write::InsertedRecord;

/// A marker-shaped `serde_json::Value` decoded through a Literal DTO
/// path (`InsertedRecord.fields`) and the numeric binding form
/// `{12: {0: slot}}` decoded through an Executable-classified edge
/// (`ConstraintsDto.default`).
///
/// LITERAL SLOT: decoded through the real `InsertedRecord` DTO
/// `Deserialize` path the marker is preserved unchanged as an ordinary
/// `QueryValue::Map` — the marker key stays data, and nothing converts it
/// into filter grammar.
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
fn literal_and_executable_slots_decode_same_marker_through_real_dtos() {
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
    // LITERAL SLOT decode: from a CLONE of the shared marker `Value`.
    let record: InsertedRecord = serde_json::from_value(marker.clone())
        .expect("marker-shaped map must decode through the InsertedRecord DTO");
    assert!(
        record.id.is_none(),
        "no `_id` was sent: the DTO id member must stay unset"
    );
    match &record.fields {
        QueryValue::Map(map) => {
            assert_eq!(
                map.get("$param"),
                Some(&QueryValue::Str("p1".to_owned())),
                "the marker key and its value must survive as ordinary map data"
            );
        }
        other => panic!("expected the marker map preserved as QueryValue::Map, got {other:?}"),
    }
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
    let refusal: Result<ConstraintsDto, _> = serde_json::from_value(json!({
        "default": {"$param": "p1"},
    }));
    let error = refusal.expect_err("named parameter maps are refused on executable slots");
    assert!(
        error
            .to_string()
            .contains("named parameter references are local-only"),
        "refusal must cite the local-only parameter rule, got {error}"
    );
}
