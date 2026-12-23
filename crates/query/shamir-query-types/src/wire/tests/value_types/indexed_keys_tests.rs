//! Exact MessagePack oracles for the IndexedKeys serializer adapter.

use crate::wire::codec::wire_encode;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use shamir_collections::{TFxMap, TMap};

fn encode_raw<T: Serialize>(value: &T) -> Vec<u8> {
    wire_encode(value).expect("wire entry point encoding succeeds")
}

fn encode<T: Serialize + DeserializeOwned + PartialEq>(value: &T) -> Vec<u8> {
    let bytes = encode_raw(value);
    let plain: T = rmp_serde::from_slice(&bytes).expect("plain fixture decode succeeds");
    let strict: T =
        crate::wire::codec::wire_decode(&bytes).expect("wire entry point decode succeeds");
    assert!(plain == *value, "plain fixture round trip differs");
    assert!(strict == *value, "wire entry point round trip differs");
    bytes
}

#[derive(Deserialize, PartialEq, Serialize)]
struct Basic {
    #[serde(rename = "renamed")]
    first: u8,
    second: Option<u8>,
}
#[derive(Deserialize, PartialEq, Serialize)]
struct Skip {
    first: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted: Option<u8>,
    last: u8,
}
#[derive(Deserialize, PartialEq, Serialize)]
struct Child {
    text: String,
}
#[derive(Deserialize, PartialEq, Serialize)]
struct Parent {
    child: Child,
    optional: Option<Child>,
}
#[derive(Deserialize, PartialEq, Serialize)]
struct Tuple(u8, String);
#[derive(Deserialize, PartialEq, Serialize)]
struct Newtype(Child);
#[derive(Deserialize, PartialEq, Serialize)]
enum Variants {
    Unit,
    Newtype(Child),
    Tuple(u8, String),
    Struct { first: u8, second: String },
}
#[derive(Deserialize, PartialEq, Serialize)]
struct FlattenOuter {
    #[serde(flatten)]
    child: Child,
}

/// Serializes structs with skipped optional fields while advancing the index.
/// Negative control for mutant "skip_field fails to advance the declaration index".
#[test]
fn struct_indexes_rename_skip_nested_option_tuple_and_newtype_have_exact_bytes() {
    // Negative control: mutant "writes field names rather than declaration indexes".
    assert_eq!(
        encode(&Basic {
            first: 7,
            second: Some(8)
        }),
        [0x82, 0x00, 0x07, 0x01, 0x08]
    );
    // Negative control: mutant "skip_field does not advance the index counter".
    assert_eq!(
        encode(&Skip {
            first: 1,
            omitted: None,
            last: 2
        }),
        [0x82, 0x00, 0x01, 0x02, 0x02]
    );
    assert_eq!(
        encode(&Parent {
            child: Child { text: "x".into() },
            optional: Some(Child { text: "y".into() })
        }),
        [0x82, 0x00, 0x81, 0x00, 0xa1, b'x', 0x01, 0x81, 0x00, 0xa1, b'y']
    );
    assert_eq!(encode(&Tuple(3, "z".into())), [0x92, 0x03, 0xa1, b'z']);
    assert_eq!(
        encode(&Newtype(Child { text: "n".into() })),
        [0x81, 0x00, 0xa1, b'n']
    );
}

/// Emits numeric enum indexes rather than variant names for every variant form.
/// Negative control for mutant "serializes variant names instead of declaration indexes".
#[test]
fn all_variant_shapes_use_numeric_indexes_and_numeric_struct_fields() {
    assert_eq!(encode(&Variants::Unit), [0x00]);
    assert_eq!(
        encode(&Variants::Newtype(Child { text: "n".into() })),
        [0x81, 0x01, 0x81, 0x00, 0xa1, b'n']
    );
}

#[test]
fn tuple_variant_uses_external_numeric_tag_and_array_payload() {
    assert_eq!(
        encode(&Variants::Tuple(4, "t".into())),
        [0x81, 0x02, 0x92, 0x04, 0xa1, b't']
    );
}

#[test]
fn struct_variant_uses_external_numeric_tag_and_indexed_map_payload() {
    assert_eq!(
        encode(&Variants::Struct {
            first: 5,
            second: "s".into()
        }),
        [0x81, 0x03, 0x82, 0x00, 0x05, 0x01, 0xa1, b's']
    );
}

/// Preserves data-map string keys, sequence form, and byte-string encoding.
/// Negative control for mutant "rewrites dynamic map keys as declaration indexes".
#[test]
fn dynamic_string_maps_sequences_and_bytes_keep_their_original_shapes() {
    // TFxMap is the workspace's HashMap<K, V, THasher> alias; use it to honor Fx policy.
    let mut standard_hash_map = TFxMap::default();
    standard_hash_map.insert("standard".to_owned(), 11_u8);
    assert_eq!(
        encode(&standard_hash_map),
        [0x81, 0xa8, b's', b't', b'a', b'n', b'd', b'a', b'r', b'd', 0x0b]
    );
    let mut tmap = TMap::default();
    tmap.insert("alias".to_owned(), Child { text: "v".into() });
    assert_eq!(
        encode(&tmap),
        [0x81, 0xa5, b'a', b'l', b'i', b'a', b's', 0x81, 0x00, 0xa1, b'v']
    );
    let mut hashmap = TFxMap::default();
    hashmap.insert("key".to_owned(), 9_u8);
    assert_eq!(encode(&hashmap), [0x81, 0xa3, b'k', b'e', b'y', 0x09]);
    let mut fxmap = TFxMap::default();
    fxmap.insert("hash-key".to_owned(), 9_u8);
    assert_eq!(
        encode(&fxmap),
        [0x81, 0xa8, b'h', b'a', b's', b'h', b'-', b'k', b'e', b'y', 0x09]
    );
    assert_eq!(encode(&vec![1_u8, 2]), [0x92, 0x01, 0x02]);
    assert_eq!(
        encode(&serde_bytes::ByteBuf::from(vec![0x11, 0x22])),
        [0xc4, 0x02, 0x11, 0x22]
    );
}

/// Pins flatten's dynamic-map forwarding: it is not a supported indexed outer-field form.
/// The serializer forwards flattened keys unchanged; callers need a dedicated wire form.
#[test]
fn flatten_is_not_indexed_and_remains_an_explicitly_unsupported_wire_shape() {
    // The flattened child key is forwarded as a dynamic string-key map entry, not an outer id.
    let encoded = encode_raw(&FlattenOuter {
        child: Child { text: "f".into() },
    });
    assert_eq!(encoded, [0x81, 0xa4, b't', b'e', b'x', b't', 0xa1, b'f']);
    let plain: FlattenOuter =
        rmp_serde::from_slice(&encoded).expect("plain flatten decode succeeds");
    assert_eq!(plain.child.text, "f");
    // The flattened key is a string, which the strict decoder rejects as an identifier.
    let strict = crate::wire::codec::wire_decode::<FlattenOuter>(&encoded);
    assert!(
        matches!(
            strict,
            Err(crate::wire::codec::StrictIdsError::InvalidIdentifier)
        ),
        "{:?}",
        strict.as_ref().err()
    );
}
