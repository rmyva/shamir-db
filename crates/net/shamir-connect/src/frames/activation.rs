//! Numeric positional frames for the session activation handshake.

use crate::common::activation::{ActivationChallenge, ACTIVATION_CHALLENGE_BYTES};
use crate::common::error::Result;
use rmpv::Value;

use super::codec::{decode_fields, encode_fields, expect_tag, field_bin_exact, field_u64};
use super::session::SessionGrant;

/// Frame tag of the server activation challenge.
pub const ACTIVATION_CHALLENGE_TAG: u8 = 0x20;
/// Frame tag of the client activation confirm.
pub const ACTIVATION_CONFIRM_TAG: u8 = 0x21;
/// Frame tag of the server activation grant.
pub const ACTIVATION_GRANT_TAG: u8 = 0x22;

/// Element count of the activation challenge frame array.
const CHALLENGE_LEN: usize = 4;
/// Element count of the activation confirm frame array.
const CONFIRM_LEN: usize = 3;
/// Element count of the activation grant frame array (tag + 8 grant).
const GRANT_LEN: usize = 9;

/// Server → client activation challenge frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationChallengeFrame {
    /// Lane-2 activation challenge payload.
    pub challenge: ActivationChallenge,
    /// Server-side session identity bound into the activation transcript.
    pub session_identity: crate::common::handle::SessionIdentity,
}

impl ActivationChallengeFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_fields(&[
            Value::from(u64::from(ACTIVATION_CHALLENGE_TAG)),
            Value::Binary(self.challenge.challenge.to_vec()),
            Value::from(self.challenge.expires_at_ns),
            Value::Binary(self.session_identity.as_bytes().to_vec()),
        ])
    }

    /// Decode one strict positional activation challenge frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "activation challenge", CHALLENGE_LEN)?;
        expect_tag(&fields, ACTIVATION_CHALLENGE_TAG, "activation challenge")?;
        Ok(Self {
            challenge: ActivationChallenge {
                challenge: field_bin_exact::<32>(fields[1], "activation challenge", "challenge")?,
                expires_at_ns: field_u64(fields[2], "activation challenge", "expires_at_ns")?,
            },
            session_identity: crate::common::handle::SessionIdentity::from_bytes(
                field_bin_exact::<32>(fields[3], "activation challenge", "session_identity")?,
            ),
        })
    }
}

/// Client → server activation confirmation frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationConfirmFrame {
    /// Challenge being confirmed.
    pub challenge: [u8; ACTIVATION_CHALLENGE_BYTES],
    /// Holder-key HMAC over the activation transcript.
    pub mac: [u8; 32],
}

impl ActivationConfirmFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_fields(&[
            Value::from(u64::from(ACTIVATION_CONFIRM_TAG)),
            Value::Binary(self.challenge.to_vec()),
            Value::Binary(self.mac.to_vec()),
        ])
    }

    /// Decode one strict positional activation confirm frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "activation confirm", CONFIRM_LEN)?;
        expect_tag(&fields, ACTIVATION_CONFIRM_TAG, "activation confirm")?;
        Ok(Self {
            challenge: field_bin_exact::<32>(fields[1], "activation confirm", "challenge")?,
            mac: field_bin_exact::<32>(fields[2], "activation confirm", "mac")?,
        })
    }
}

/// Server → client activation grant frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationGrantFrame {
    /// Session grant carried in the same frame.
    pub session: SessionGrant,
}

impl ActivationGrantFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut fields = vec![Value::from(u64::from(ACTIVATION_GRANT_TAG))];
        fields.extend(self.session.to_values()?);
        encode_fields(&fields)
    }

    /// Decode one strict positional activation grant frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "activation grant", GRANT_LEN)?;
        expect_tag(&fields, ACTIVATION_GRANT_TAG, "activation grant")?;
        Ok(Self {
            session: SessionGrant::from_values(&fields, 1, "activation grant")?,
        })
    }
}
