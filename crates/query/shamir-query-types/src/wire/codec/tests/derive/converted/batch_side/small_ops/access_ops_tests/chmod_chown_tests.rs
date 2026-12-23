use crate::admin::{ChgrpOp, ChmodOp, ChownOp};
use crate::wire::codec::{wire_decode, wire_encode};

use super::fixtures::{wire_table_ref, REF19};

#[test]
fn chmod_u16_boundaries_exact_frames_and_round_trips() {
    // u16 boundaries: fixint 1, uint8 2, uint16 3; frame = 26 + suffix_len.
    let boundaries: [(u16, usize, &[u8]); 6] = [
        (0, 1, &[0x00][..]),                  // positive fixint
        (127, 1, &[0x7f][..]),                // positive fixint
        (128, 2, &[0xcc, 0x80][..]),          // uint8
        (255, 2, &[0xcc, 0xff][..]),          // uint8
        (256, 3, &[0xcd, 0x01, 0x00][..]),    // uint16
        (65_535, 3, &[0xcd, 0xff, 0xff][..]), // uint16
    ];
    for (v, suffix_len, suffix) in boundaries {
        let mut expected = vec![0x83, 0x00];
        expected.extend_from_slice(REF19);
        expected.extend_from_slice(&[0x01]);
        expected.extend_from_slice(suffix);
        expected.extend_from_slice(&[0x02, 0xa2, b'a', b'b']);
        assert_eq!(expected.len(), 26 + suffix_len, "u16 {v} width");
        let chmod = ChmodOp {
            chmod: wire_table_ref(),
            mode: v,
            hmac: Some("ab".into()),
        };
        assert_eq!(wire_encode(&chmod).unwrap(), &expected[..], "u16 {v}");
        assert_eq!(wire_decode::<ChmodOp>(&expected).unwrap(), chmod);
    }
}

#[test]
fn access_ops_skip_holes_encode_correctly_sized_maps_and_round_trip() {
    // serde_derive 1.0.229 counts ONLY the emitted fields in the
    // serialize_struct length (ser.rs:348-360: each skip_serializing_if field
    // contributes `if cond { 0 } else { 1 }`), and IndexedKeys forwards that
    // length to serialize_map (indexed_keys.rs:289-296), which rmp-serde
    // writes eagerly (encode.rs:741-751). With hmac None the header is
    // therefore a CORRECT two-entry map and the frame decodes.
    let chgrp = ChgrpOp {
        chgrp: wire_table_ref(),
        group: Some(3),
        hmac: None,
    };
    // 23 bytes; recount 1: 1 header + 1 key + 19 ref + 2 key/value; recount 2.
    let chgrp_bytes = [
        0x82, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n',
        0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x03,
    ];
    assert_eq!(wire_encode(&chgrp).unwrap(), &chgrp_bytes[..]);
    let decoded = wire_decode::<ChgrpOp>(&chgrp_bytes).unwrap();
    assert_eq!(decoded, chgrp);
    assert_eq!(decoded.hmac, None);
    // Canonical re-encode: identical bytes.
    assert_eq!(wire_encode(&decoded).unwrap(), &chgrp_bytes[..]);
    // ChownOp's skip hole is pinned the same way: correct two-entry header.
    let chown = ChownOp {
        chown: chgrp.chgrp.clone(),
        owner: 7,
        hmac: None,
    };
    // 23 bytes; recount 1: 1 header + 1 key + 19 ref + 2 key/value; recount 2.
    let chown_bytes = [
        0x82, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n',
        0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x07,
    ];
    assert_eq!(wire_encode(&chown).unwrap(), &chown_bytes[..]);
    let decoded = wire_decode::<ChownOp>(&chown_bytes).unwrap();
    assert_eq!(decoded, chown);
    assert_eq!(decoded.hmac, None);
    assert_eq!(decoded.owner, 7);
    assert_eq!(wire_encode(&decoded).unwrap(), &chown_bytes[..]);
    let chmod = ChmodOp {
        chmod: chgrp.chgrp.clone(),
        mode: 448,
        hmac: None,
    };
    // 25 bytes; recount 1: 1 header + 1 key + 19 ref + 1 key + 3 uint16 mode;
    // recount 2: token count.
    let chmod_bytes = [
        0x82, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n',
        0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xcd, 0x01, 0xc0,
    ];
    assert_eq!(wire_encode(&chmod).unwrap(), &chmod_bytes[..]);
    let decoded = wire_decode::<ChmodOp>(&chmod_bytes).unwrap();
    assert_eq!(decoded, chmod);
    assert_eq!(decoded.hmac, None);
    assert_eq!(decoded.mode, 448);
    assert_eq!(wire_encode(&decoded).unwrap(), &chmod_bytes[..]);
}

#[test]
fn chgrp_group_none_is_nil_and_defaults_to_none_when_absent() {
    // group has NO skip attribute, so Some is the payload and None is nil.
    // 27 bytes; recount 1: 1 header + 1 key + 19 ref + 2 (key + nil) + 4 (key/hmac);
    // recount 2: 27 tokens from the literal.
    let group_none = ChgrpOp {
        chgrp: wire_table_ref(),
        group: None,
        hmac: Some("ab".into()),
    };
    let bytes = [
        0x83, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n',
        0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xc0, 0x02, 0xa2, b'a', b'b',
    ];
    assert_eq!(wire_encode(&group_none).unwrap(), &bytes[..]);
    assert_eq!(wire_decode::<ChgrpOp>(&bytes).unwrap(), group_none);
    // A correctly-sized two-entry map omitting field id 1 decodes with
    // group defaulting to None (serde field default).
    // 25 bytes; recount 1: 1 + 1 + 19 + 1 key + 3 (hmac); recount 2: token count.
    let group_absent = [
        0x82, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n',
        0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa2, b'a', b'b',
    ];
    let decoded = wire_decode::<ChgrpOp>(&group_absent).unwrap();
    assert_eq!(decoded.group, None);
    assert_eq!(decoded.hmac.as_deref(), Some("ab"));
}
