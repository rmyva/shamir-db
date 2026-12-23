//! Reservation guarantees for the retired administrative HMAC v2 tags:
//! 0x0020-0x0023 (the former token-admin ops) are permanently reserved and
//! unused — no surviving `DbRequest` canonicalizes with them, and the
//! historical named token fixtures are refused at decode.

use crate::auth::SecretString;
use crate::hmac::canonical_db_request;
use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::DbRequest;
use shamir_types::mpack;

/// The canonical-v2 prefix bytes ("shamir-db hmac canonical v2\0").
const PREFIX: &[u8] = b"shamir-db hmac canonical v2\0";

/// The surviving administrative requests still canonicalize with their
/// existing tags (SetSuperuser 0x0017, SetReplicator 0x0018, CreateScramUser
/// 0x0019, KickSessions 0x0024) and never with a reserved tag 0x0020-0x0023.
#[test]
fn surviving_admin_requests_use_their_own_tags_never_reserved() {
    let requests = [
        (
            0x0017u16,
            DbRequest::SetSuperuser {
                user: "alice".into(),
                on: true,
                hmac: None,
            },
        ),
        (
            0x0018,
            DbRequest::SetReplicator {
                user: "replicator".into(),
                on: false,
                hmac: None,
            },
        ),
        (
            0x0019,
            DbRequest::CreateScramUser {
                name: "scram-user".into(),
                password: SecretString::from("excluded".to_owned()),
                roles: vec![],
                hmac: None,
            },
        ),
        (
            0x0024,
            DbRequest::KickSessions {
                user: "alice".into(),
                session: None,
                hmac: None,
            },
        ),
    ];
    for (tag, request) in requests {
        let canonical = canonical_db_request(&request)
            .unwrap_or_else(|error| panic!("canonical encoding failed: {error:?}"));
        assert!(
            canonical.starts_with(PREFIX),
            "canonical bytes must carry the v2 prefix"
        );
        let encoded_tag =
            u16::from_be_bytes([canonical[PREFIX.len()], canonical[PREFIX.len() + 1]]);
        assert_eq!(encoded_tag, tag, "surviving admin op keeps its own tag");
        assert!(
            !(0x0020..=0x0023).contains(&encoded_tag),
            "reserved tag {encoded_tag:#06x} must never be emitted"
        );
    }
}

/// The historical named token request fixtures (`create_api_token`,
/// `list_api_tokens`, `revoke_api_token`, `revoke_user_tokens` maps) are
/// refused at decode by BOTH the named serde surface and the numeric wire
/// decoder — the reserved tags 0x0020-0x0023 never become reachable again.
#[test]
fn historical_named_token_requests_are_refused_at_decode() {
    let fixtures = [
        mpack!({
            "op": "create_api_token",
            "label": "svc",
            "ttl_secs": 60_i64,
            "mode": "read_only",
            "channels": "both",
            "databases": ["app"],
            "for_user": "svc"
        }),
        mpack!({ "op": "list_api_tokens", "for_user": "bob" }),
        mpack!({ "op": "revoke_api_token", "id": "AAAAAAAAAAAAAAAAAAAAAA" }),
        mpack!({ "op": "revoke_user_tokens", "user": "bob" }),
    ];
    for fixture in fixtures {
        let bytes = rmp_serde::to_vec_named(&fixture).unwrap();
        assert!(
            rmp_serde::from_slice::<DbRequest>(&bytes).is_err(),
            "named decode must refuse the historical token request {bytes:02x?}"
        );
        assert!(
            matches!(
                wire_decode::<DbRequest>(&bytes),
                Err(StrictIdsError::InvalidIdentifier)
            ),
            "wire decode must refuse the historical token request {bytes:02x?}"
        );
    }
}
