//! Byte-exact pins of the local named splice projection
//! (`named_bytes`) the client keeps at the addon boundary, including the
//! historical high-id cast as a compatibility fixture.

use shamir_query_types::subscription_wire::{CheckedGrant, SubscribeGrant, UnsubscribeGrant};

use super::named_bytes as production_named_bytes;

fn hex_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

fn named_bytes(grant: &CheckedGrant) -> Vec<u8> {
    production_named_bytes(grant).expect("named projection encode")
}

/// Projection 2 — named local bytes: the local named splice projection
/// (`named_bytes`) for the same input is byte-exact
/// (§1 named grant twin with sub 7).
#[test]
fn named_projection_is_byte_exact() {
    let bytes = named_bytes(&CheckedGrant::Subscribe(SubscribeGrant::granted(1, 7)));
    assert_eq!(
        bytes,
        hex_bytes(
            "83b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401a373756207"
        ),
        "named subscribe grant bytes"
    );
    let bytes = named_bytes(&CheckedGrant::Unsubscribe(UnsubscribeGrant::new(7)));
    // §1 unsubscribe literal, byte for byte.
    assert_eq!(
        bytes,
        hex_bytes("82b1756e7375627363726962655f6772616e74c3a67375625f696407"),
        "named unsubscribe grant bytes"
    );
}

/// High-id legacy fixture: at the named splice boundary the historical
/// `as i64` cast is preserved (-1 for u64::MAX) while the numeric
/// projection keeps the exact u64 — the two projections stay separate.
#[test]
fn high_id_cast_is_a_named_boundary_fixture_only() {
    let bytes = named_bytes(&CheckedGrant::Unsubscribe(UnsubscribeGrant::new(u64::MAX)));
    assert_eq!(
        bytes,
        hex_bytes("82b1756e7375627363726962655f6772616e74c3a67375625f6964ff"),
        "named high-id cast"
    );
    let bytes = named_bytes(&CheckedGrant::Subscribe(SubscribeGrant::granted(
        1,
        u64::MAX,
    )));
    assert_eq!(
        bytes,
        hex_bytes(
            "83b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401a3737562ff"
        ),
        "named subscribe high-id cast"
    );
}
