use shamir_query_types::subscription_wire::{decode_push, encode_push};

use super::subscription_data;

/// `decode_push` and the data bin inside it.
pub fn check(data: &[u8]) -> bool {
    let Ok(push) = decode_push(data) else {
        return false;
    };
    let first = encode_push(&push).expect("a decoded push encodes");
    let again = decode_push(&first).expect("an encoded push decodes");
    assert_eq!(push, again);
    assert_eq!(first, encode_push(&again).expect("a decoded push encodes"));
    if let Some(bin) = &push.data {
        subscription_data::check(bin);
    }
    true
}
