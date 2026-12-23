use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct DerivedCount {
    first: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    optional: Option<u8>,
    last: u8,
}

#[derive(Debug, PartialEq)]
struct ManualCount(DerivedCount);

impl Serialize for ManualCount {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::wire::codec::field_count::serialize_indexed_struct(
            serializer,
            "DerivedCount",
            &[
                ("first", true),
                ("optional", self.0.optional.is_some()),
                ("last", true),
            ],
            |state, index| match index {
                0 => state.serialize_field("first", &self.0.first),
                1 => state.serialize_field("optional", &self.0.optional),
                2 => state.serialize_field("last", &self.0.last),
                _ => unreachable!(),
            },
        )
    }
}

#[derive(Debug)]
struct MissingField;

impl Serialize for MissingField {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::wire::codec::field_count::serialize_indexed_struct(
            serializer,
            "MissingField",
            &[("first", true)],
            |_, _| Ok(()),
        )
    }
}

#[derive(Debug)]
struct DuplicateField;

impl Serialize for DuplicateField {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::wire::codec::field_count::serialize_indexed_struct(
            serializer,
            "DuplicateField",
            &[("first", true)],
            |state, _| {
                state.serialize_field("first", &1)?;
                state.serialize_field("first", &2)
            },
        )
    }
}

#[test]
fn helper_rejects_missing_and_duplicate_closure_writes() {
    assert_eq!(
        crate::wire::codec::wire_encode(&MissingField)
            .unwrap_err()
            .to_string(),
        "indexed struct closure omitted an included field"
    );
    assert_eq!(
        crate::wire::codec::wire_encode(&DuplicateField)
            .unwrap_err()
            .to_string(),
        "indexed struct closure wrote an unexpected field"
    );
}

#[test]
fn helper_counts_only_included_fields_but_preserves_decl_indices() {
    assert_eq!(
        crate::wire::codec::field_count::indexed_struct_field_count(&[
            ("first", true),
            ("optional", false),
            ("last", true),
        ]),
        2
    );
    for optional in [None, Some(7)] {
        let derived = DerivedCount {
            first: 1,
            optional,
            last: 9,
        };
        let value = ManualCount(derived);
        let derived_bytes = crate::wire::codec::wire_encode(&value.0).unwrap();
        let manual_bytes = crate::wire::codec::wire_encode(&value).unwrap();
        assert_eq!(manual_bytes, derived_bytes);
    }
}
