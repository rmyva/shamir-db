use crate::admin::{ChgrpOp, ChmodOp, ChownOp};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

use super::fixtures::{wire_table_ref, CHGRP_FULL, CHMOD_FULL, CHOWN_FULL, REF19};

#[test]
fn access_ops_full_frames_have_exact_bytes_and_round_trip() {
    let chgrp = ChgrpOp {
        chgrp: wire_table_ref(),
        group: Some(3),
        hmac: Some("ab".into()),
    };
    let chown = ChownOp {
        chown: wire_table_ref(),
        owner: 7,
        hmac: Some("ab".into()),
    };
    let chmod = ChmodOp {
        chmod: wire_table_ref(),
        mode: 448,
        hmac: Some("ab".into()),
    };
    assert_eq!(wire_encode(&chgrp).unwrap(), CHGRP_FULL);
    assert_eq!(wire_decode::<ChgrpOp>(CHGRP_FULL).unwrap(), chgrp);
    assert_eq!(wire_encode(&chown).unwrap(), CHOWN_FULL);
    assert_eq!(wire_decode::<ChownOp>(CHOWN_FULL).unwrap(), chown);
    assert_eq!(wire_encode(&chmod).unwrap(), CHMOD_FULL);
    assert_eq!(wire_decode::<ChmodOp>(CHMOD_FULL).unwrap(), chmod);
}

#[test]
fn chgrp_and_chown_u64_boundaries_exact_frames_and_round_trips() {
    // Full frames use hmac = Some("ab") so the eager three-entry header is
    // satisfied and the frame is decodable. Frame = 0x83, 0: REF, 1: suffix,
    // 2: "ab" = 26 + suffix_len bytes (suffix widths hand-derived per entry).
    let boundaries: [(u64, usize, &[u8]); 10] = [
        (0, 1, &[0x00][..]),                                     // positive fixint
        (127, 1, &[0x7f][..]),                                   // positive fixint
        (128, 2, &[0xcc, 0x80][..]),                             // uint8
        (255, 2, &[0xcc, 0xff][..]),                             // uint8
        (256, 3, &[0xcd, 0x01, 0x00][..]),                       // uint16
        (65_535, 3, &[0xcd, 0xff, 0xff][..]),                    // uint16
        (65_536, 5, &[0xce, 0x00, 0x01, 0x00, 0x00][..]),        // uint32
        (4_294_967_295, 5, &[0xce, 0xff, 0xff, 0xff, 0xff][..]), // uint32
        (
            4_294_967_296,
            9,
            &[0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00][..],
        ), // uint64
        (
            u64::MAX,
            9,
            &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        ), // uint64
    ];
    for (v, suffix_len, suffix) in boundaries {
        let mut expected = vec![0x83, 0x00];
        expected.extend_from_slice(REF19);
        expected.extend_from_slice(&[0x01]);
        expected.extend_from_slice(suffix);
        expected.extend_from_slice(&[0x02, 0xa2, b'a', b'b']);
        assert_eq!(expected.len(), 26 + suffix_len, "u64 {v} width");
        let chgrp = ChgrpOp {
            chgrp: wire_table_ref(),
            group: Some(v),
            hmac: Some("ab".into()),
        };
        assert_eq!(wire_encode(&chgrp).unwrap(), &expected[..], "u64 {v}");
        assert_eq!(wire_decode::<ChgrpOp>(&expected).unwrap(), chgrp);
        let chown = ChownOp {
            chown: chgrp.chgrp.clone(),
            owner: v,
            hmac: Some("ab".into()),
        };
        assert_eq!(wire_encode(&chown).unwrap(), &expected[..], "u64 {v}");
        assert_eq!(wire_decode::<ChownOp>(&expected).unwrap(), chown);
    }
}

fn assert_rejected<T>(bytes: &[u8], expected: Expected)
where
    T: serde::de::DeserializeOwned + std::fmt::Debug,
{
    let error = crate::wire::codec::wire_decode::<T>(bytes).expect_err("invalid frame decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

fn positional<T: serde::de::DeserializeOwned + std::fmt::Debug>() {
    let error = crate::wire::codec::wire_decode::<T>(&[0x92, 0x00, 0x81, 0x02])
        .expect_err("positional decoded");
    assert!(matches!(error, StrictIdsError::PositionalStruct));
}

#[test]
fn access_ops_reject_frames_derive_their_classes_from_the_real_paths() {
    // Field 1 value per type: group Some(3), owner 7, mode 448 (uint16).
    let field_one: [&[u8]; 3] = [&[0x03][..], &[0x07][..], &[0xcd, 0x01, 0xc0][..]];
    // Undeclared member id 3 (declared ids are 0..=2): deny_unknown_fields -> Decode.
    for one in field_one {
        let mut frame = vec![0x83, 0x00];
        frame.extend_from_slice(REF19);
        frame.extend_from_slice(&[0x01]);
        frame.extend_from_slice(one);
        frame.extend_from_slice(&[0x03, 0x00]);
        assert_rejected::<ChgrpOp>(&frame, Expected::Decode);
        assert_rejected::<ChownOp>(&frame, Expected::Decode);
        assert_rejected::<ChmodOp>(&frame, Expected::Decode);
    }
    // Wrong member type: string where the id-1 integer is expected -> Decode.
    let mut wrong = vec![0x82, 0x00];
    wrong.extend_from_slice(REF19);
    wrong.extend_from_slice(&[0x01, 0xa1, b'x']);
    assert_rejected::<ChgrpOp>(&wrong, Expected::Decode);
    assert_rejected::<ChownOp>(&wrong, Expected::Decode);
    assert_rejected::<ChmodOp>(&wrong, Expected::Decode);
    // Trailing bytes after a full valid frame -> Decode.
    assert_rejected::<ChgrpOp>(&[CHGRP_FULL, &[0xff][..]].concat(), Expected::Decode);
    assert_rejected::<ChownOp>(&[CHOWN_FULL, &[0xff][..]].concat(), Expected::Decode);
    assert_rejected::<ChmodOp>(&[CHMOD_FULL, &[0xff][..]].concat(), Expected::Decode);
    // Scalar where a struct map is expected -> Decode.
    assert_rejected::<ChgrpOp>(&[0x01], Expected::Decode);
    assert_rejected::<ChownOp>(&[0x01], Expected::Decode);
    assert_rejected::<ChmodOp>(&[0x01], Expected::Decode);
    // Positional array where a struct map is expected -> PositionalStruct.
    positional::<ChgrpOp>();
    positional::<ChownOp>();
    positional::<ChmodOp>();
}
