use shamir_query_types::wire::preflight::{decode_db_response, encode_reply};

/// `decode_db_response`: no panic and a stable round trip.
pub fn check(data: &[u8]) -> bool {
    let decoded = decode_db_response(data);
    if let Ok(response) = &decoded {
        let first = encode_reply(response).expect("a decoded reply encodes");
        let again = decode_db_response(&first).expect("an encoded reply decodes");
        let second = encode_reply(&again).expect("a decoded reply encodes");
        assert_eq!(first, second, "reply bytes change on a second round trip");
        assert_eq!(format!("{response:?}"), format!("{again:?}"));
    }
    decoded.is_ok()
}
