use shamir_query_types::subscription_wire::{
    decode_subscription_data, encode_subscription_data, SubscriptionData,
};

use super::raw_values;

/// `decode_subscription_data`: no panic and a stable round trip.
pub fn check(data: &[u8]) -> bool {
    let Ok(mut value) = decode_subscription_data(data) else {
        return false;
    };
    let refused = encode_subscription_data(&value).is_err();
    let raw = match &mut value {
        SubscriptionData::ReactiveSuccess(response) => raw_values::stand_in_all(response),
        _ => false,
    };
    assert_eq!(refused, raw, "only a raw result value refuses to encode");
    let first = encode_subscription_data(&value).expect("decoded data encodes");
    let mut again = decode_subscription_data(&first).expect("encoded data decodes");
    if let (true, SubscriptionData::ReactiveSuccess(response)) = (raw, &mut again) {
        raw_values::resolve_all(response);
    }
    // Debug, not `==`: a NaN inside a record is not equal to itself.
    assert_eq!(format!("{value:?}"), format!("{again:?}"));
    assert_eq!(
        first,
        encode_subscription_data(&again).expect("decoded data encodes")
    );
    true
}
