use shamir_types::types::common::TMap;

use crate::filter::{FieldId, IdPath};
use crate::filter::{FilterValue, FnCall};
use crate::ops::write::DVal;
use crate::read::FieldTarget;
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn numeric_document_maps_use_exact_canonical_binary_field_keys() {
    let field = FieldId::new(1).unwrap();
    let mut map = TMap::default();
    map.insert(field, DVal::Int(1));
    let value = DVal::Map(map);
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(bytes, [0x81, 0xc4, 0x01, 0x01, 0x01]);
    assert_eq!(wire_decode::<DVal>(&bytes).unwrap(), value);
}

#[test]
fn dval_decode_rejects_nesting_over_depth_cap() {
    let mut bytes = vec![0x91; 65];
    bytes.push(0xc0);
    assert!(wire_decode::<DVal>(&bytes).is_err());
}

#[test]
fn dval_executable_serializes_numeric_bytes_on_a_plain_serializer() {
    // The numeric wire encoding is the plain serializer encoding: both
    // `wire_encode` and `rmp_serde::to_vec_named` emit the same EXT frame.
    let value = DVal::Executable(FilterValue::Param {
        slot: crate::read::BindingSlot(1),
    });
    let expected = [0xc7, 0x05, 0x01, 0x81, 0x0c, 0x81, 0x00, 0x01];
    assert_eq!(wire_encode(&value).unwrap(), expected);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), expected);
}

#[test]
fn document_map_decoder_rejects_non_bin_and_noncanonical_keys() {
    assert!(wire_decode::<DVal>(&[0x81, 0xa1, b'1', 0x01]).is_err());
    assert!(wire_decode::<DVal>(&[0x81, 0xc4, 0x02, 0x01, 0x00, 0x01]).is_err());
}

#[test]
fn executable_extension_accepts_only_top_level_executable_values() {
    let value = DVal::Executable(FilterValue::Param {
        slot: crate::read::BindingSlot(1),
    });
    let bytes = wire_encode(&value).unwrap();
    // EXT +1 payload is exactly one numeric executable FilterValue:
    // Param slot 1 is `{12:{0:1}}` = `81 0c 81 00 01` (5 data bytes).
    assert_eq!(bytes, [0xc7, 0x05, 0x01, 0x81, 0x0c, 0x81, 0x00, 0x01]);
    assert_eq!(wire_decode::<DVal>(&bytes).unwrap(), value);
    assert!(wire_encode(&DVal::Executable(FilterValue::Int(1))).is_err());
    assert!(wire_decode::<DVal>(&[0xd4, 0x01, 0x02]).is_err());
    assert!(wire_decode::<DVal>(&[0xc7, 0x03, 0x01, 0x81, 0x02, 0x01]).is_err());
    // Binding slots are unsigned-only: a signed positive slot marker inside
    // the operand payload is refused.
    assert!(wire_decode::<DVal>(&[0xc7, 0x06, 0x01, 0x81, 0x0c, 0x81, 0x00, 0xd0, 0x01]).is_err());
    let payload = wire_encode(&FilterValue::Param {
        slot: crate::read::BindingSlot(1),
    })
    .unwrap();
    let mut trailing = vec![0xc7, (payload.len() + 1) as u8, 0x01];
    trailing.extend(payload);
    trailing.push(0x00);
    assert!(wire_decode::<DVal>(&trailing).is_err());
}

#[test]
fn executable_extension_allows_refs_only_in_the_defined_nested_context() {
    let value = DVal::Executable(FilterValue::FnCall {
        call: FnCall::complex(
            "f",
            vec![FilterValue::FieldRef {
                path: FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
            }],
        ),
    });
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(wire_decode::<DVal>(&bytes).unwrap(), value);

    let nested_ref = FilterValue::FnCall {
        call: FnCall::complex(
            "f",
            vec![FilterValue::Array(vec![FilterValue::FieldRef {
                path: FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
            }])],
        ),
    };
    assert!(wire_encode(&DVal::Executable(nested_ref.clone())).is_err());
    let payload = wire_encode(&nested_ref).unwrap();
    let mut malformed = vec![0xc7, payload.len() as u8, 0x01];
    malformed.extend(payload);
    assert!(wire_decode::<DVal>(&malformed).is_err());
}

#[test]
fn reflective_key_roundtrips_and_rejects_invalid_or_trailing_payloads() {
    let value = DVal::ReflectiveKey {
        scope: 300,
        field: FieldId::new(7).unwrap(),
    };
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(bytes, [0xc7, 0x05, 0x02, 0x92, 0xcd, 0x01, 0x2c, 0x07]);
    assert_eq!(wire_decode::<DVal>(&bytes).unwrap(), value);

    assert!(wire_decode::<DVal>(&[0xc7, 0x01, 0x02, 0x01]).is_err());
    assert!(wire_decode::<DVal>(&[0xc7, 0x03, 0x02, 0x92, 0xff, 0x01]).is_err());
    assert!(wire_decode::<DVal>(&[0xc7, 0x03, 0x02, 0x92, 0x01, 0xff]).is_err());
    assert!(wire_decode::<DVal>(&[0xc7, 0x04, 0x02, 0x92, 0xa1, b'1', 0x01]).is_err());
    assert!(wire_decode::<DVal>(&[0xc7, 0x04, 0x02, 0x92, 0x01, 0xa1, b'1']).is_err());
    assert!(wire_decode::<DVal>(&[0xc7, 0x04, 0x02, 0x92, 0x01, 0x01, 0x00]).is_err());
    // Scope 1 encoded as uint8 instead of its shortest positive fixint form.
    assert!(wire_decode::<DVal>(&[0xc7, 0x04, 0x02, 0x92, 0xcc, 0x01, 0x01]).is_err());
    // Reflective-key payloads are exact positional tuples, not named maps.
    assert!(wire_decode::<DVal>(&[
        0xc7, 0x0f, 0x02, 0x82, 0xa5, b's', b'c', b'o', b'p', b'e', 0x01, 0xa5, b'f', b'i', b'e',
        b'l', b'd', 0x01,
    ])
    .is_err());
}

/// EXT 32 frame of the operand extension around `payload`.
fn operand_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0xc9];
    frame.extend((payload.len() as u32).to_be_bytes());
    frame.push(0x01);
    frame.extend(payload);
    frame
}

/// An operand inside the literal document of an operand is refused before it is
/// decoded, so nesting costs no stack; the decoder is usable afterwards.
#[test]
fn an_operand_inside_an_operand_is_refused_without_descending() {
    let mut value = vec![0xc0];
    for _ in 0..5_000 {
        // `{15: {0: <document>}}`: a literal document.
        let mut document = vec![0x81, 0x0f, 0x81, 0x00];
        document.extend(&value);
        value = operand_frame(&document);
    }
    let error = wire_decode::<DVal>(&value).unwrap_err().to_string();
    assert!(error.contains("cannot contain another operand"), "{error}");

    let param = DVal::Executable(FilterValue::Param {
        slot: crate::read::BindingSlot(1),
    });
    let two = DVal::Array(vec![param.clone(), param]);
    let bytes = wire_encode(&two).unwrap();
    assert_eq!(wire_decode::<DVal>(&bytes).unwrap(), two);
}

/// What an extension carries is held to the nesting limit of a frame.
#[test]
fn an_operand_payload_is_held_to_the_frame_nesting_limit() {
    let mut payload = vec![0x91; 300];
    payload.push(0xc0);
    let error = wire_decode::<DVal>(&operand_frame(&payload))
        .unwrap_err()
        .to_string();
    assert!(error.contains("nesting limit 256"), "{error}");
}
