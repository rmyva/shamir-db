use crate::descriptor::IndexDescriptor;
use crate::kind::IndexKind;
use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};
use smallvec::SmallVec;

/// Ceiling for the decode in this test; the descriptor is far smaller.
const MAX_BYTES: usize = 4096;

#[test]
fn descriptor_round_trip() {
    let mut paths: SmallVec<[Vec<u64>; 2]> = SmallVec::new();
    paths.push(vec![1, 2, 3]);
    let d = IndexDescriptor::new(
        7,
        "users_email",
        42,
        paths,
        IndexKind::Btree { unique: true },
    );
    let bytes = to_bytes(&d).expect("postcard encode");
    let got: IndexDescriptor = from_bytes(&bytes, MAX_BYTES).expect("postcard decode");
    assert_eq!(got.id, 7);
    assert_eq!(got.name, "users_email");
    assert_eq!(got.name_interned, 42);
    assert_eq!(got.paths[0], vec![1, 2, 3]);
}
