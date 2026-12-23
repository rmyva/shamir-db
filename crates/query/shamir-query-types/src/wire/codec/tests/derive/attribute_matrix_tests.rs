use crate::wire::codec::tests::derive::typed_error_contract;
use serde::{Deserialize, Serialize};
use shamir_wire_derive::WireCodec;

fn deserialize_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    u8::deserialize(d)
}
fn never_skip<T>(_: &T) -> bool {
    false
}
// Serde cannot serialize an internally tagged newtype variant that holds a primitive, so every
// toy carries a struct payload, which is also what the real tagged enums carry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ToyPayload {
    n: u8,
}
mod maybe_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(value: &Option<u8>, serializer: S) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u8>, D::Error> {
        Option::<u8>::deserialize(deserializer)
    }
}

macro_rules! tagged_toy {
    ($test:ident, $name:ident, [$($container:meta),*], [$($field_attr:meta),*],
     $field_ty:ty, $field_value:expr, $field_wire:expr, $deny:expr) => {
        #[derive(Debug, Clone, PartialEq, WireCodec)]
        $(#[$container])*
        #[wire_codec(crate = "crate")]
        enum $name {
            Unit,
            Newtype(ToyPayload),
            Struct {
                $(#[serde($field_attr)])*
                field: $field_ty,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                child: Option<Box<$name>>,
                #[serde(default, skip_serializing_if = "Vec::is_empty")]
                children: Vec<$name>,
            },
            #[serde(rename = "renamed")]
            Renamed,
        }
        #[test]
        fn $test() {
            for (value, expected) in [
                ($name::Unit, &[0x00][..]),
                (
                    $name::Newtype(ToyPayload { n: 7 }),
                    &[0x81, 0x01, 0x81, 0x00, 0x07][..],
                ),
                ($name::Renamed, &[0x03][..]),
            ] {
                assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), expected);
                assert_eq!(crate::wire::codec::wire_decode::<$name>(expected).unwrap(), value);
            }
            let value = $name::Struct { field: $field_value, child: None, children: vec![] };
            let golden: &[u8] = $field_wire;
            assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), golden, "numeric oracle {}", stringify!($name));
            assert_eq!(crate::wire::codec::wire_decode::<$name>(golden).unwrap(), value);

            for &(bytes, expected) in typed_error_contract::CASES {
                let error = crate::wire::codec::wire_decode::<$name>(bytes).unwrap_err();
                assert!(typed_error_contract::matches(&error, expected), "{}: {error:?}", stringify!($name));
            }
            let positional_payload = [0x81, 0x02, 0x91, 0x07];
            assert!(crate::wire::codec::wire_decode::<$name>(&positional_payload).is_err());
            // The unknown member is built from the field's own bytes, so it is valid for every
            // field type: payload map of two entries, the field at id 0 and an unknown id 3.
            let mut unknown_member = vec![0x81, 0x02, 0x82, 0x00];
            unknown_member.extend_from_slice(&golden[4..]);
            unknown_member.extend_from_slice(&[0x03, 0xc0]);
            let decoded = crate::wire::codec::wire_decode::<$name>(&unknown_member);
            if $deny {
                assert!(decoded.is_err(), "{} must deny unknown payload members", stringify!($name));
            } else {
                assert!(matches!(decoded, Ok($name::Struct { .. })), "{} must ignore unknown payload members", stringify!($name));
            }

            let base = $field_value;
            let deep = (0..8).fold($name::Unit, |child, _| $name::Struct {
                field: base.clone(), child: Some(Box::new(child)), children: vec![],
            });
            let deep_bytes = crate::wire::codec::wire_encode(&deep).unwrap();
            assert_eq!(crate::wire::codec::wire_decode::<$name>(&deep_bytes).unwrap(), deep);
        }
    };
}

// GO table derived from the snapshot's 15 enums. Every row has a behaviorally derived toy,
// declaration-order byte constants, typed negatives, and depth-8 decode.
// DbRequest: default/skip/deserialize_with (plus the with case is shared below).
tagged_toy!(
    toy_db_request,
    ToyDbRequest,
    [],
    [
        default,
        skip_serializing_if = "never_skip",
        deserialize_with = "deserialize_number"
    ],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
// DbResponse: with; ReplResponse adds default+skip to the same with combination.
tagged_toy!(
    toy_db_response,
    ToyDbResponse,
    [],
    [with = "serde_bytes"],
    Vec<u8>,
    vec![7],
    &[0x81, 0x02, 0x81, 0x00, 0xc4, 0x01, 0x07],
    false
);
tagged_toy!(
    toy_repl_response,
    ToyReplResponse,
    [],
    [
        default,
        skip_serializing_if = "never_skip",
        with = "serde_bytes"
    ],
    Vec<u8>,
    vec![7],
    &[0x81, 0x02, 0x81, 0x00, 0xc4, 0x01, 0x07],
    false
);
// ReplRequest and ActivityRow: default+skip_serializing_if.
tagged_toy!(
    toy_repl_request,
    ToyReplRequest,
    [],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
tagged_toy!(
    toy_activity_row,
    ToyActivityRow,
    [],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
// VisibilityState and VisibilityWait: deny_unknown_fields.
tagged_toy!(
    toy_visibility,
    ToyVisibility,
    [serde(deny_unknown_fields)],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// SelectItem: deny; variant rename; default+skip+deserialize_with.
tagged_toy!(
    toy_select_item,
    ToySelectItem,
    [serde(deny_unknown_fields)],
    [
        default,
        skip_serializing_if = "never_skip",
        deserialize_with = "deserialize_number"
    ],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// SelectExpr: deny with Box<Self>, Vec<Self>, Option<Self> field paths.
tagged_toy!(
    toy_select_expr,
    ToySelectExpr,
    [serde(deny_unknown_fields)],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// Pagination: deny; default+skip_serializing_if+with.
tagged_toy!(
    toy_pagination,
    ToyPagination,
    [serde(deny_unknown_fields)],
    [
        default,
        skip_serializing_if = "never_skip",
        with = "maybe_option"
    ],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// Temporal: deny; default+skip_serializing_if.
tagged_toy!(
    toy_temporal,
    ToyTemporal,
    [serde(deny_unknown_fields)],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// Filter: default+skip+deserialize_with and recursive alternatives.
tagged_toy!(
    toy_filter,
    ToyFilter,
    [],
    [
        default,
        skip_serializing_if = "never_skip",
        deserialize_with = "deserialize_number"
    ],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
// ListOp: deny; renamed variant and default+skip fields.
tagged_toy!(
    toy_list_op,
    ToyListOp,
    [serde(deny_unknown_fields)],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// SchemaMigrationAdminOp and SchemaMigrationOp: default field.
tagged_toy!(
    toy_migration_admin,
    ToyMigrationAdmin,
    [],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
tagged_toy!(
    toy_migration,
    ToyMigration,
    [],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);

#[test]
fn omitted_option_field_keeps_its_declaration_index() {
    // `field` (declaration index 0) is skipped because it is None, so `child` must still be
    // written under its own declaration index 1 and not shift down to 0.
    let value = ToyReplRequest::Struct {
        field: None,
        child: Some(Box::new(ToyReplRequest::Unit)),
        children: vec![],
    };
    assert_eq!(
        crate::wire::codec::wire_encode(&value).unwrap(),
        [0x81, 0x02, 0x81, 0x01, 0x00]
    );
    assert_eq!(
        crate::wire::codec::wire_decode::<ToyReplRequest>(&[0x81, 0x02, 0x81, 0x01, 0x00]).unwrap(),
        value
    );
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Closed {
    value: Option<u8>,
}
#[derive(Debug, Deserialize, PartialEq)]
struct Permissive {
    value: Option<u8>,
}

#[test]
fn permissive_struct_ignores_unknown_wire_member_while_closed_struct_rejects() {
    let bytes = [0x82, 0x00, 0xc0, 0x09, 0xc0];
    assert!(crate::wire::codec::wire_decode::<Closed>(&bytes).is_err());
    assert_eq!(
        crate::wire::codec::wire_decode::<Permissive>(&bytes).unwrap(),
        Permissive { value: None }
    );
}
