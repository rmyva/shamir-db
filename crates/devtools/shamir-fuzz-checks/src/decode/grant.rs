use shamir_query_types::subscription_wire::{decode_grant, encode_grant};

/// `decode_grant`: no panic and a stable round trip.
pub fn check(data: &[u8]) -> bool {
    let Ok(grant) = decode_grant(data) else {
        return false;
    };
    let first = encode_grant(&grant).expect("a decoded grant encodes");
    let again = decode_grant(&first).expect("an encoded grant decodes");
    assert_eq!(grant, again);
    assert_eq!(
        first,
        encode_grant(&again).expect("a decoded grant encodes")
    );
    true
}
