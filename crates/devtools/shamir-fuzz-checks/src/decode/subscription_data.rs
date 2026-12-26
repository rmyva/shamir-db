use shamir_query_types::subscription_wire::{decode_subscription_data, encode_subscription_data};

/// `decode_subscription_data`: no panic and a stable round trip.
pub fn check(data: &[u8]) -> bool {
    let Ok(value) = decode_subscription_data(data) else {
        return false;
    };
    let first = encode_subscription_data(&value).expect("decoded data encodes");
    let again = decode_subscription_data(&first).expect("encoded data decodes");
    // Debug, not `==`: a NaN inside a record is not equal to itself.
    assert_eq!(format!("{value:?}"), format!("{again:?}"));
    assert_eq!(
        first,
        encode_subscription_data(&again).expect("decoded data encodes")
    );
    true
}
