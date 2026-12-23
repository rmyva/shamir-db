//! Strict classification of the pre-auth first frame.

use shamir_connect::common::msgpack_extent;
use shamir_connect::common::msgpack_reader::MsgpackReader;
use shamir_connect::frames::key_login::KEY_LOGIN_HELLO_TAG;
use shamir_connect::frames::reconnect::RECONNECT_REQUEST_TAG;

/// Classification of the strict-decoded first frame.
pub(in crate::sync::connection) enum FirstFrameKind {
    Scram,
    KeyLogin,
    Reconnect,
}

/// Strictly classify a pre-auth first frame.
///
/// The whole buffer must be exactly one MessagePack ARRAY (trailing
/// bytes, maps, named maps and non-arrays are all refused). The tag in
/// slot 0 decides:
/// - numeric `KEY_LOGIN_HELLO_TAG` → key login,
/// - numeric `RECONNECT_REQUEST_TAG` → reconnect,
/// - a string in slot 0 of a 4-slot array → SCRAM activation.
///
/// Anything else — including unknown integer tags, old numeric request
/// envelopes (role 0/1/2/3) and old resume frames — is rejected (`None`).
pub(in crate::sync::connection) fn classify_first_frame(buf: &[u8]) -> Option<FirstFrameKind> {
    let len = msgpack_extent::scan(buf)?;
    if len != buf.len() {
        return None;
    }
    let mut fields = MsgpackReader::new(buf);
    let count = fields.array_len()?;
    if count == 0 {
        return None;
    }
    // A read tag consumes slot 0: only an unread slot 0 can be the username.
    match fields.uint() {
        Some(tag) if tag == u64::from(KEY_LOGIN_HELLO_TAG) => Some(FirstFrameKind::KeyLogin),
        Some(tag) if tag == u64::from(RECONNECT_REQUEST_TAG) => Some(FirstFrameKind::Reconnect),
        Some(_) => None,
        None => (count == 4 && fields.str().is_some()).then_some(FirstFrameKind::Scram),
    }
}
