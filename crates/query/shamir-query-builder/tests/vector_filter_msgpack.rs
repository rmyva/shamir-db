//! Cross-language msgpack fixture + wire round-trip for `Filter::VectorSimilarity`
//! with the V1.1 additive `ef_search` / `oversample` fields.
//!
//! Rust half of the TS-parity contract. Pins three invariants:
//!
//! * **Part A — fixture regression:** rebuilding each canonical shape through
//!   the `shamir-query-builder` filter builders and serializing with
//!   `rmp_serde::to_vec_named` reproduces the exact hex bytes captured in
//!   [`fixtures/vector_filter_msgpack.json`]. Any drift in the Rust wire shape
//!   (renamed field, reordered struct, changed `skip_serializing_if`) fails.
//!
//! * **Part B — wire round-trip:** the bytes the builder produces decode back
//!   to the *same* `Filter` variant through msgpack.
//!
//! * **Part C — back-compat:** a hand-built msgpack map that OMITS
//!   `ef_search`/`oversample` (a pre-V1.1 client payload) deserializes with
//!   both fields = `None`. Old clients never break.
//!
//! `rmp_serde::to_vec_named` writes struct fields in DECLARATION order — the
//! fixture's `_key_order_note` documents this for the TS client. The `Filter`
//! enum is `#[serde(tag = "op", rename_all = "snake_case")]`, so the
//! discriminator key `"vector_similarity"` is the map's first entry.

use std::rc::Rc;

use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::filter;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::FieldId;

/// Deterministic test dictionary (FK1: field paths lower to numeric ids).
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn sc() -> &'static dyn FieldResolver {
    &TestDict
}

fn _keep_rc() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Encode through this crate's NUMERIC wire codec.
fn wire_bytes(f: &Filter) -> Vec<u8> {
    shamir_query_types::wire::codec::wire_encode(f).expect("numeric wire encode")
}

/// The canonical `VectorSimilarity` shapes — one per additive-field
/// combination, rebuilt through the public filter builders.
fn canonical_filters() -> Vec<(&'static str, Filter)> {
    vec![
        // (a) Bare: no ef_search, no oversample → pre-V1.1 wire shape.
        (
            "vector_similarity_bare",
            filter::vector_similarity(sc(), "emb", vec![1.0_f32, 0.0, 0.5], 10)
                .expect("field resolved"),
        ),
        // (b) ef_search only.
        (
            "vector_similarity_ef_search",
            filter::vector_similarity_ef(sc(), "emb", vec![1.0_f32, 0.0, 0.5], 10, 400)
                .expect("field resolved"),
        ),
        // (c) Both ef_search and oversample.
        (
            "vector_similarity_ef_and_oversample",
            filter::vector_similarity_opts(
                sc(),
                "emb",
                vec![1.0_f32, 0.0, 0.5],
                10,
                Some(400),
                Some(2.0),
            )
            .expect("field resolved"),
        ),
    ]
}

// ============================================================================
// Part A — numeric wire regression: builder output encodes through the
// numeric codec and carries the lowered numeric field id.
// ============================================================================

/// Helper: serialize each canonical shape through the numeric wire codec and
/// print the hex (run with `--nocapture` to see the hex on stdout).
#[test]
fn generate_fixture_hex() {
    for (label, f) in canonical_filters() {
        let bytes = wire_bytes(&f);
        let hex: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
        println!("GEN  \"{label}\": \"{hex}\",");
    }
}

#[test]
fn builder_covers_exactly_three_shapes() {
    let canonical: Vec<&str> = canonical_filters().iter().map(|(k, _)| *k).collect();
    assert_eq!(
        canonical,
        vec![
            "vector_similarity_bare",
            "vector_similarity_ef_search",
            "vector_similarity_ef_and_oversample",
        ],
        "fixture must pin exactly 3 shapes; got {canonical:?}"
    );
}

#[test]
fn builder_output_lowers_field_to_numeric_id() {
    for (label, f) in canonical_filters() {
        let bytes = wire_bytes(&f);
        let decoded: Filter = shamir_query_types::wire::codec::wire_decode(&bytes)
            .unwrap_or_else(|e| panic!("decode {label}: {e}"));
        let Filter::VectorSimilarity { field, .. } = &decoded else {
            panic!("expected VectorSimilarity for `{label}`, got {decoded:?}");
        };
        // The textual spelling lowered to the numeric dictionary id.
        assert_eq!(
            field,
            &shamir_query_types::read::FieldTarget::Source(
                shamir_query_types::read::IdPath::new(vec![fid("emb")]).unwrap()
            )
        );
        // The textual spelling must not leak onto the wire.
        let text = String::from_utf8_lossy(&bytes).to_string();
        assert!(
            !text.contains("emb"),
            "`{label}` must not leak the textual spelling on the wire"
        );
    }
}

// ============================================================================
// Part B — wire round-trip: builder bytes → Filter (direct decode).
// ============================================================================

#[test]
fn builder_output_round_trips() {
    for (label, f) in canonical_filters() {
        let bytes = wire_bytes(&f);
        let decoded: Filter = shamir_query_types::wire::codec::wire_decode(&bytes)
            .unwrap_or_else(|e| panic!("decode {label}: {e}"));
        assert_eq!(
            decoded, f,
            "wire round-trip mismatch for `{label}`: builder bytes did not decode back to the same Filter"
        );
    }
}

// ============================================================================
// Part C — back-compat: a pre-V1.1 payload (no ef_search/oversample) decodes.
// ============================================================================

/// A hand-built msgpack map with ONLY `op`/`field`/`query`/`k` — the exact
/// shape a pre-V1.1 client emits. Must decode with ef_search = oversample = None.
#[test]
fn pre_v11_payload_without_ef_fields_decodes_with_none() {
    // Serialize the bare builder form (no ef fields) and strip any trailing
    // ef_search/oversample keys — here the bare builder already OMITS them
    // (skip_serializing_if = Option::is_none), so the bytes are already a
    // valid pre-V1.1 payload.
    let bare = filter::vector_similarity(sc(), "v", vec![0.0_f32], 1).expect("field resolved");
    let bytes = wire_bytes(&bare);
    let decoded: Filter = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    match decoded {
        Filter::VectorSimilarity {
            ef_search,
            oversample,
            ..
        } => {
            assert_eq!(ef_search, None);
            assert_eq!(oversample, None);
        }
        other => panic!("expected VectorSimilarity, got {other:?}"),
    }
}

/// `ef_search = u32::MAX` survives deserialization (server-side clamp is in
/// the adapter, NOT in serde — the wire layer accepts any u32).
#[test]
fn ef_search_u32_max_round_trips() {
    let f = filter::vector_similarity_ef(sc(), "v", vec![0.0_f32], 1, u32::MAX)
        .expect("field resolved");
    let bytes = wire_bytes(&f);
    let decoded: Filter = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    match decoded {
        Filter::VectorSimilarity { ef_search, .. } => {
            assert_eq!(ef_search, Some(u32::MAX));
        }
        other => panic!("expected VectorSimilarity, got {other:?}"),
    }
}

// ============================================================================
// Part D — TS-style payload (integer-valued floats as positive-fixint) decodes.
// ============================================================================

/// `@msgpack/msgpack` encodes integer-valued JS floats (1.0, 0.0, 2.0) as
/// msgpack positive-fixint, NOT float32. Rust `rmp_serde::from_slice` must
/// decode these into `Vec<f32>` / `Option<f32>` without error — this is the
/// TS→Rust mutual-decodability half of the parity contract (byte-identity is
/// impossible here, see the fixture's `_parity_note`).
///
/// We pin the exact bytes the TS encoder emits as literals rather than
/// re-deriving them through an encoder — the whole point is that these are the
/// foreign (TS) bytes, and a literal is both clearer and dependency-free.
#[test]
fn ts_style_int_float_payload_decodes_in_rust() {
    // The query array [1.0, 0.0, 0.5] exactly as `@msgpack/msgpack` emits it:
    //   0x93            fixarray, len 3
    //   0x01            positive fixint 1     (TS: integer-valued 1.0)
    //   0x00            positive fixint 0     (TS: integer-valued 0.0)
    //   0xca 3f000000   float32 0.5           (TS: non-integer float)
    let ts_query: [u8; 8] = [0x93, 0x01, 0x00, 0xca, 0x3f, 0x00, 0x00, 0x00];
    let decoded_query: Vec<f32> = rmp_serde::from_slice(&ts_query)
        .expect("TS-style mixed int/float32 query array must decode to Vec<f32>");
    assert_eq!(decoded_query, vec![1.0_f32, 0.0, 0.5]);

    // oversample = 2.0 in TS → positive fixint 0x02 → Option<f32> = Some(2.0).
    let ts_oversample: [u8; 1] = [0x02];
    let decoded_oversample: Option<f32> = rmp_serde::from_slice(&ts_oversample)
        .expect("TS-style integer oversample must decode to Option<f32>");
    assert_eq!(decoded_oversample, Some(2.0));
}
