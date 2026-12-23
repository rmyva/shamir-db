//! Refusals of the strict Postcard decoder: oversize, truncated, wrong-type
//! and trailing-byte inputs must be typed errors, never a panic and never a
//! silently accepted value.

use crate::codecs::basic::postcard::{from_bytes, to_bytes, PostcardError};

#[test]
fn refuses_input_above_the_cap_before_decoding() {
    // `[0x05]` is a valid encoding of `5u8` on its own, so a `TooLarge` here
    // can only come from the cap check that runs before the decoder does.
    assert_eq!(
        from_bytes::<u8>(&[0x05], 0),
        Err(PostcardError::TooLarge {
            len: 1,
            max_bytes: 0,
        })
    );

    let large = vec![0u8; 16];
    let bytes = to_bytes(&large).unwrap();
    assert_eq!(
        from_bytes::<Vec<u8>>(&bytes, 15),
        Err(PostcardError::TooLarge {
            len: bytes.len(),
            max_bytes: 15,
        })
    );
}

#[test]
fn accepts_input_exactly_at_the_cap() {
    let bytes = to_bytes(&42u8).unwrap();
    assert_eq!(from_bytes::<u8>(&bytes, bytes.len()), Ok(42));
}

#[test]
fn refuses_truncated_input() {
    assert_eq!(from_bytes::<u8>(&[], 8), Err(PostcardError::Truncated));

    // A varint whose continuation bit promises another byte that is missing.
    let bytes = to_bytes(&300u32).unwrap();
    assert_eq!(&bytes[..], &[0xAC, 0x02]);
    assert_eq!(
        from_bytes::<u32>(&bytes[..1], 8),
        Err(PostcardError::Truncated)
    );

    // A length prefix larger than the remaining payload.
    let text = to_bytes(&"hello".to_string()).unwrap();
    assert_eq!(
        from_bytes::<String>(&text[..3], 8),
        Err(PostcardError::Truncated)
    );
}

#[test]
fn refuses_trailing_bytes() {
    let mut input = to_bytes(&42u8).unwrap().to_vec();
    assert_eq!(input, vec![0x2A]);
    input.push(0x00);
    assert_eq!(
        from_bytes::<u8>(&input, 8),
        Err(PostcardError::TrailingBytes { remaining: 1 })
    );

    let mut input = to_bytes(&true).unwrap().to_vec();
    input.extend_from_slice(&[0x01, 0x02, 0x03]);
    assert_eq!(
        from_bytes::<bool>(&input, 16),
        Err(PostcardError::TrailingBytes { remaining: 3 })
    );
}

#[test]
fn refuses_wrong_type_input_the_format_can_detect() {
    // Invalid `bool` discriminant.
    assert!(matches!(
        from_bytes::<bool>(&[0x02], 8),
        Err(PostcardError::Decode(_))
    ));
    // Invalid `Option` discriminant.
    assert!(matches!(
        from_bytes::<Option<u8>>(&[0x02], 8),
        Err(PostcardError::Decode(_))
    ));
    // A string payload that is not UTF-8.
    assert!(matches!(
        from_bytes::<String>(&[0x01, 0xFF], 8),
        Err(PostcardError::Decode(_))
    ));
}

#[test]
fn catches_a_narrower_wrong_type_through_the_trailing_bytes() {
    let bytes = to_bytes(&300u64).unwrap();
    assert_eq!(&bytes[..], &[0xAC, 0x02]);
    // Read as `u8`, the first byte is taken as the value and the second is left
    // over, so the mistyped read is caught as a trailing byte.
    assert_eq!(
        from_bytes::<u8>(&bytes, 8),
        Err(PostcardError::TrailingBytes { remaining: 1 })
    );
}

#[test]
fn a_wrong_type_that_consumes_every_byte_still_decodes() {
    // Postcard has no type tags (neither does bincode): a value read as a type
    // that happens to consume the same bytes is accepted. The strict decoder
    // rejects leftover bytes, not a type — callers must know `T`.
    let bytes = to_bytes(&300u32).unwrap();
    assert_eq!(&bytes[..], &[0xAC, 0x02]);
    assert_eq!(from_bytes::<u16>(&bytes, 8), Ok(300));
}

#[test]
fn error_messages_name_the_failure() {
    assert_eq!(
        PostcardError::TooLarge {
            len: 9,
            max_bytes: 4,
        }
        .to_string(),
        "Postcard input of 9 bytes exceeds the 4-byte decode cap"
    );
    assert_eq!(
        PostcardError::Truncated.to_string(),
        "Failed to decode postcard data: input truncated"
    );
    assert_eq!(
        PostcardError::TrailingBytes { remaining: 2 }.to_string(),
        "Failed to decode postcard data: 2 trailing byte(s) after the value"
    );
}
