use shamir_query_types::wire::preflight::{decode_db_response, encode_reply};
use shamir_query_types::wire::DbResponse;

use super::raw_values;

/// `decode_db_response`: no panic and a stable round trip.
pub fn check(data: &[u8]) -> bool {
    let Ok(mut response) = decode_db_response(data) else {
        return false;
    };
    let refused = encode_reply(&response).is_err();
    let raw = match &mut response {
        DbResponse::Batch { response } | DbResponse::TxBatch { response } => {
            raw_values::stand_in_all(response)
        }
        DbResponse::CursorPage { page, .. } => raw_values::stand_in(page),
        _ => false,
    };
    assert_eq!(refused, raw, "only a raw result value refuses to encode");
    let first = encode_reply(&response).expect("a decoded reply encodes");
    let mut again = decode_db_response(&first).expect("an encoded reply decodes");
    if raw {
        match &mut again {
            DbResponse::Batch { response } | DbResponse::TxBatch { response } => {
                raw_values::resolve_all(response)
            }
            DbResponse::CursorPage { page, .. } => raw_values::resolve(page),
            _ => {}
        }
    }
    let second = encode_reply(&again).expect("a decoded reply encodes");
    assert_eq!(first, second, "reply bytes change on a second round trip");
    assert_eq!(format!("{response:?}"), format!("{again:?}"));
    true
}
