use super::super::helpers::payload;
use super::harness::{
    empty_remap, full_remap, harness, nested, replaced, row_case, row_case_lenient, Xorshift,
    ROW_CAP,
};
use crate::repo::seed::install::translate_row;
use bytes::Bytes;
use shamir_collections::TMap;
use shamir_storage::error::DbError;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::value::InnerValue;

#[test]
fn translate_row_refuses_cuts_replacements_and_random_blobs() {
    let good = payload();
    assert!(good.len() <= 512, "fixture grew; add stride per the brief");
    let remap = empty_remap();
    for cut in 0..good.len() {
        // A strict prefix cannot decode: truncated frame or trailing stop.
        row_case(
            "row-prefix",
            &good[..cut],
            &remap,
            &format!("cut at offset {cut} of {}", good.len()),
        );
    }
    for offset in 0..good.len() {
        for byte in [0x00u8, 0xff, 0x7f, 0x80] {
            let mutated = replaced(&good, offset, byte);
            row_case_lenient(
                "row-replace",
                &mutated,
                &remap,
                &format!(
                    "offset {offset} byte {byte:#04x} (original {:#04x})",
                    good[offset]
                ),
            );
        }
    }
    let mut rng = Xorshift(0x2132_0001);
    for index in 0..200 {
        let blob = rng.bytes(64);
        row_case_lenient("row-random", &blob, &remap, &format!("random blob {index}"));
    }
    // Inflated framing: the 16 MiB row budget must refuse before any copy.
    let oversized = vec![0xa4u8; ROW_CAP + 1];
    let owned = Bytes::from(oversized.clone());
    let result = harness("row-over-cap", &oversized, ROW_CAP, move || {
        translate_row(owned.clone(), &empty_remap())
    });
    match result {
        Err(DbError::Codec(msg)) => assert!(
            msg.contains("frame budget"),
            "row-over-cap: expected the frame-budget refusal, got: {msg}",
        ),
        other => {
            panic!("row-over-cap must be refused with the frame-budget codec error, got {other:?}",)
        }
    }
}

#[test]
fn translate_row_refuses_deep_nesting_beyond_decoder_depth() {
    let hostile = nested(100).to_bytes().unwrap();
    row_case(
        "row-nesting",
        &hostile,
        &full_remap(),
        "nesting depth 100 against the decoder depth cap 64",
    );
}

// Round trip: decode(encode(x)) gives back x, and translation through the
// bindings yields exactly the remapped seed value, canonically re-encoded.
#[test]
fn translate_row_round_trip_is_canonical() {
    let good = payload();
    let original = {
        let mut nested = TMap::default();
        nested.insert(InternerKey::new(900), InnerValue::Bin(vec![0, 255]));
        let mut root = TMap::default();
        root.insert(
            InternerKey::new(700),
            InnerValue::List(vec![InnerValue::Map(nested)]),
        );
        InnerValue::Map(root)
    };
    let decoded_seed = InnerValue::from_bytes(&good).unwrap();
    assert!(matches!(decoded_seed, InnerValue::Map(_)));
    assert_eq!(
        decoded_seed, original,
        "decoded seed payload must equal the independently built original",
    );
    assert_eq!(
        decoded_seed.to_bytes().unwrap(),
        good,
        "seed payload must already be canonical",
    );
    // full_remap renames field ids 700 -> 11 and 900 -> 22.
    let expected = {
        let mut inner = TMap::default();
        inner.insert(InternerKey::new(22), InnerValue::Bin(vec![0, 255]));
        let mut root = TMap::default();
        root.insert(
            InternerKey::new(11),
            InnerValue::List(vec![InnerValue::Map(inner)]),
        );
        InnerValue::Map(root)
    };
    let translated = translate_row(good.clone(), &full_remap()).unwrap();
    let value = InnerValue::from_bytes(&translated)
        .unwrap_or_else(|e| panic!("translated seed row does not decode: {e}"));
    assert!(matches!(value, InnerValue::Map(_)));
    let reencoded = value.to_bytes().unwrap();
    assert_eq!(
        reencoded, translated,
        "decoded translated value must re-encode to the same canonical bytes",
    );
    assert_eq!(
        reencoded,
        expected.to_bytes().unwrap(),
        "decoded translated value must equal the remapped seed payload",
    );
    // The empty remap leaves the seed's ids 700/900 unbound: typed refusal.
    let refused = translate_row(good.clone(), &empty_remap());
    assert!(
        matches!(refused, Err(DbError::Codec(_))),
        "unbound seed ids must be a typed Codec refusal, got {refused:?}",
    );
    let _ = harness("row-valid", &good, ROW_CAP, || {
        translate_row(good.clone(), &full_remap()).unwrap()
    });
}
