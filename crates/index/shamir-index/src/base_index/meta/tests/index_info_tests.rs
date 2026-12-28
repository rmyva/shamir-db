use super::IndexInfo;
use crate::base_index::index_definition::IndexDefinition;

/// `Clone` splits the registry: the clone starts from the same snapshot Arc
/// (so it sees every pre-clone write), but from then on each instance has
/// its own `ArcSwap` cell and writes through one never reach the other. The
/// decode round-trip is likewise an independent cell seeded from the
/// persisted bytes.
#[test]
fn clone_and_decode_split_cells_after_the_snapshot() {
    let from = IndexInfo::from_definitions([IndexDefinition::new(7, Vec::new())]);
    let cloned = from.clone();
    assert!(
        cloned.contains(7),
        "clone must start from the pre-clone snapshot"
    );
    let extra = IndexDefinition::new(9, Vec::new());
    from.add_index(extra.clone());
    assert!(from.contains(9));
    assert!(
        !cloned.contains(9),
        "a post-clone write must stay in its own cell"
    );

    let bytes = from.encode_bytes().expect("crate encoder");
    let decoded = IndexInfo::decode_bytes(&bytes).expect("crate encoder round-trip");
    assert!(decoded.contains(9));
    assert_eq!(decoded.get_index(9), Some(extra.clone()));
    let late = IndexDefinition::new(11, Vec::new());
    decoded.add_index(late.clone());
    assert!(
        !from.contains(11),
        "a write via the decoded handle must stay in its own cell"
    );
}

/// A pre-migration record (no family frame) must be refused, not lifted to
/// `Ready`. Its bytes are also indistinguishable from a truncated
/// current-shape record, which is why the framing — not byte position — is the
/// discriminator now. The payload comes from the real encoder.
#[test]
fn decode_bytes_refuses_state_less_legacy_blob() {
    let legacy_bytes = postcard::to_allocvec(&vec![IndexDefinition::new(7, Vec::new())])
        .expect("unframed legacy fixture");
    let err = IndexInfo::decode_bytes(&legacy_bytes)
        .expect_err("an unframed IndexInfo payload must be refused, not lifted to Ready");
    assert!(
        err.to_string().contains("unsupported old format"),
        "refusal must name the unsupported old format, got {err}"
    );
}

/// The current encoder's bytes decode cleanly, keep every definition, and a
/// single appended byte is refused (strict full-consumption decode).
#[test]
fn decode_bytes_refuses_trailing_byte() {
    let from = IndexInfo::from_definitions([IndexDefinition::new(7, Vec::new())]);
    let bytes = from.encode_bytes().expect("crate encoder");
    let decoded = IndexInfo::decode_bytes(&bytes).expect("current bytes decode");
    assert_eq!(decoded.len(), 1);
    let mut hostile = bytes.to_vec();
    hostile.push(0xa5);
    assert_eq!(hostile.len(), bytes.len() + 1);
    assert!(
        IndexInfo::decode_bytes(&hostile).is_err(),
        "trailing byte must be refused by IndexInfo::decode_bytes; actual {} bytes, \
         expected {}, first differing offset {}",
        hostile.len(),
        bytes.len(),
        bytes.len()
    );
}
