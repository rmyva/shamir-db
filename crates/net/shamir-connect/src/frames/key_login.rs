//! Numeric positional frames for the key-login handshake.

use crate::common::credential::{CredentialAlgorithm, HolderProof, UserPublicKey, UserSignature};
use crate::common::error::Result;
use crate::common::key_login::{
    KeyLoginChallenge, KeyLoginClientProofs, KeyLoginGrant, KeyLoginHello,
    KEY_LOGIN_CHALLENGE_ID_BYTES,
};
use crate::common::wire::ChallengeRotationWire;
use rmpv::Value;

use super::codec::{
    decode_fields, encode_fields, expect_tag, field_bin, field_bin_exact, field_opt_bin, field_str,
    field_u64, field_u8,
};
use super::session::SessionGrant;

/// Frame tag of the client hello.
pub const KEY_LOGIN_HELLO_TAG: u8 = 0x10;
/// Frame tag of the server challenge.
pub const KEY_LOGIN_CHALLENGE_TAG: u8 = 0x11;
/// Frame tag of the client proofs.
pub const KEY_LOGIN_PROOFS_TAG: u8 = 0x12;
/// Frame tag of the server grant/receipt.
pub const KEY_LOGIN_GRANT_TAG: u8 = 0x13;

/// Element count of the hello frame array.
const HELLO_LEN: usize = 8;
/// Element count of the challenge frame array.
const CHALLENGE_LEN: usize = 9;
/// Element count of the proofs frame array.
const PROOFS_LEN: usize = 6;
/// Element count of the grant frame array (tag + 8 receipt + 8 grant).
const GRANT_LEN: usize = 17;

/// Positional wire frame wrapping a [`KeyLoginHello`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLoginHelloFrame {
    /// Account username.
    pub username: String,
    /// Credential key identifier.
    pub kid: String,
    /// User credential algorithm.
    pub algorithm: CredentialAlgorithm,
    /// Client nonce.
    pub client_nonce: [u8; 32],
    /// Intended audience.
    pub audience: String,
    /// Ephemeral session-signing public key.
    pub session_signing_key: UserPublicKey,
    /// Authority the client dialled and signs over (`host:port` or the IPC
    /// endpoint); the server signs it only when the listener answers to it.
    pub authority: String,
}

impl KeyLoginHelloFrame {
    /// Build the wire frame from the lane-2 hello payload and the dialled
    /// authority.
    pub fn from_hello(hello: &KeyLoginHello, authority: &str) -> Self {
        Self {
            username: hello.username.clone(),
            kid: hello.kid.clone(),
            algorithm: hello.algorithm,
            client_nonce: hello.client_nonce,
            audience: hello.audience.clone(),
            session_signing_key: hello.session_signing_key,
            authority: authority.to_owned(),
        }
    }

    /// Convert back to the lane-2 hello payload.
    pub fn to_hello(&self) -> KeyLoginHello {
        KeyLoginHello {
            username: self.username.clone(),
            kid: self.kid.clone(),
            algorithm: self.algorithm,
            client_nonce: self.client_nonce,
            audience: self.audience.clone(),
            session_signing_key: self.session_signing_key,
        }
    }

    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_fields(&[
            Value::from(u64::from(KEY_LOGIN_HELLO_TAG)),
            Value::from(self.username.as_str()),
            Value::from(self.kid.as_str()),
            Value::from(u64::from(self.algorithm.as_u8())),
            Value::Binary(self.client_nonce.to_vec()),
            Value::from(self.audience.as_str()),
            Value::Binary(self.session_signing_key.as_bytes().to_vec()),
            Value::from(self.authority.as_str()),
        ])
    }

    /// Decode one strict positional hello frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "key login hello", HELLO_LEN)?;
        expect_tag(&fields, KEY_LOGIN_HELLO_TAG, "key login hello")?;
        Ok(Self {
            username: field_str(fields[1], "key login hello", "username")?,
            kid: field_str(fields[2], "key login hello", "kid")?,
            algorithm: CredentialAlgorithm::from_u8(field_u8(
                fields[3],
                "key login hello",
                "algorithm",
            )?)?,
            client_nonce: field_bin_exact::<32>(fields[4], "key login hello", "client_nonce")?,
            audience: field_str(fields[5], "key login hello", "audience")?,
            session_signing_key: UserPublicKey::from_bytes(field_bin_exact::<32>(
                fields[6],
                "key login hello",
                "session_signing_key",
            )?),
            authority: field_str(fields[7], "key login hello", "authority")?,
        })
    }
}

/// Positional wire frame wrapping a [`KeyLoginChallenge`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLoginChallengeFrame {
    /// Connection nonce bound into the hello transcript.
    pub connection_nonce: [u8; 32],
    /// Lane-2 challenge payload.
    pub challenge: KeyLoginChallenge,
}

impl KeyLoginChallengeFrame {
    /// Wrap a lane-2 challenge payload.
    pub fn new(connection_nonce: [u8; 32], challenge: KeyLoginChallenge) -> Self {
        Self {
            connection_nonce,
            challenge,
        }
    }

    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let challenge = &self.challenge;
        let rotation = match &challenge.challenge_rotation {
            None => Value::Nil,
            Some(payload) => {
                let wire = ChallengeRotationWire {
                    previous_pub: payload.previous_pub.to_vec(),
                    transition_until_ns: payload.transition_until_ns,
                    rotation_proof: payload.rotation_proof.to_vec(),
                };
                Value::Binary(wire.encode()?)
            }
        };
        encode_fields(&[
            Value::from(u64::from(KEY_LOGIN_CHALLENGE_TAG)),
            Value::Binary(self.connection_nonce.to_vec()),
            Value::Binary(challenge.server_nonce.to_vec()),
            Value::Binary(challenge.challenge_id.to_vec()),
            Value::from(challenge.expires_at_ns),
            Value::Binary(challenge.server_identity_key.to_vec()),
            Value::from(challenge.server_identity_version),
            rotation,
            Value::Binary(challenge.challenge_sig.to_vec()),
        ])
    }

    /// Decode one strict positional challenge frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "key login challenge", CHALLENGE_LEN)?;
        expect_tag(&fields, KEY_LOGIN_CHALLENGE_TAG, "key login challenge")?;
        let challenge_rotation = match field_opt_bin(fields[7], "key login challenge", "rotation")?
        {
            None => None,
            Some(inner) => Some(ChallengeRotationWire::decode(inner)?.into_payload()?),
        };
        Ok(Self {
            connection_nonce: field_bin_exact::<32>(
                fields[1],
                "key login challenge",
                "connection_nonce",
            )?,
            challenge: KeyLoginChallenge {
                server_nonce: field_bin_exact::<32>(
                    fields[2],
                    "key login challenge",
                    "server_nonce",
                )?,
                challenge_id: field_bin_exact::<16>(
                    fields[3],
                    "key login challenge",
                    "challenge_id",
                )?,
                expires_at_ns: field_u64(fields[4], "key login challenge", "expires_at_ns")?,
                server_identity_key: field_bin_exact::<32>(
                    fields[5],
                    "key login challenge",
                    "server_identity_key",
                )?,
                server_identity_version: field_u64(
                    fields[6],
                    "key login challenge",
                    "server_identity_version",
                )?,
                challenge_rotation,
                challenge_sig: field_bin_exact::<64>(
                    fields[8],
                    "key login challenge",
                    "challenge_sig",
                )?,
            },
        })
    }
}

/// Positional wire frame wrapping a [`KeyLoginClientProofs`] payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLoginProofsFrame {
    /// Identifier of the challenge being answered.
    pub challenge_id: [u8; KEY_LOGIN_CHALLENGE_ID_BYTES],
    /// Lane-2 proof payload.
    pub proofs: KeyLoginClientProofs,
}

impl KeyLoginProofsFrame {
    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let proofs = &self.proofs;
        encode_fields(&[
            Value::from(u64::from(KEY_LOGIN_PROOFS_TAG)),
            Value::Binary(self.challenge_id.to_vec()),
            Value::Binary(proofs.credential_proof.as_bytes().to_vec()),
            Value::Binary(proofs.session_key_proof.encode()),
            Value::Binary(proofs.server_identity_key.to_vec()),
            Value::Binary(proofs.challenge_transcript_hash.to_vec()),
        ])
    }

    /// Decode one strict positional proofs frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "key login proofs", PROOFS_LEN)?;
        expect_tag(&fields, KEY_LOGIN_PROOFS_TAG, "key login proofs")?;
        let session_key_proof = HolderProof::decode(&field_bin(
            fields[3],
            "key login proofs",
            "session_key_proof",
        )?)?;
        Ok(Self {
            challenge_id: field_bin_exact::<16>(fields[1], "key login proofs", "challenge_id")?,
            proofs: KeyLoginClientProofs {
                credential_proof: UserSignature::from_bytes(field_bin_exact::<64>(
                    fields[2],
                    "key login proofs",
                    "credential_proof",
                )?),
                session_key_proof,
                server_identity_key: field_bin_exact::<32>(
                    fields[4],
                    "key login proofs",
                    "server_identity_key",
                )?,
                challenge_transcript_hash: field_bin_exact::<32>(
                    fields[5],
                    "key login proofs",
                    "challenge_transcript_hash",
                )?,
            },
        })
    }
}

/// Positional wire frame wrapping a [`KeyLoginGrant`] plus the session grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLoginGrantFrame {
    /// Account username.
    pub username: String,
    /// Credential key identifier.
    pub kid: String,
    /// Ephemeral session-signing public key.
    pub session_signing_key: UserPublicKey,
    /// Intended audience.
    pub audience: String,
    /// Server identity public key.
    pub server_identity_key: [u8; 32],
    /// Server identity key version.
    pub server_identity_version: u64,
    /// Challenge transcript hash.
    pub challenge_transcript_hash: [u8; 32],
    /// Ed25519 receipt signature over the receipt transcript.
    pub receipt_sig: [u8; 64],
    /// Session grant carried in the same frame.
    pub session: SessionGrant,
}

impl KeyLoginGrantFrame {
    /// Build the wire frame from the lane-2 receipt plus session grant.
    pub fn from_grant(grant: &KeyLoginGrant, receipt_sig: [u8; 64], session: SessionGrant) -> Self {
        Self {
            username: grant.username.clone(),
            kid: grant.kid.clone(),
            session_signing_key: grant.session_signing_key,
            audience: grant.audience.clone(),
            server_identity_key: grant.server_identity_key,
            server_identity_version: grant.server_identity_version,
            challenge_transcript_hash: grant.challenge_transcript_hash,
            receipt_sig,
            session,
        }
    }

    /// Convert back to the lane-2 receipt payload.
    pub fn to_grant(&self) -> KeyLoginGrant {
        KeyLoginGrant {
            username: self.username.clone(),
            kid: self.kid.clone(),
            session_signing_key: self.session_signing_key,
            audience: self.audience.clone(),
            server_identity_key: self.server_identity_key,
            server_identity_version: self.server_identity_version,
            challenge_transcript_hash: self.challenge_transcript_hash,
        }
    }

    /// Encode as a strict positional MessagePack array.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut fields = vec![
            Value::from(u64::from(KEY_LOGIN_GRANT_TAG)),
            Value::from(self.username.as_str()),
            Value::from(self.kid.as_str()),
            Value::Binary(self.session_signing_key.as_bytes().to_vec()),
            Value::from(self.audience.as_str()),
            Value::Binary(self.server_identity_key.to_vec()),
            Value::from(self.server_identity_version),
            Value::Binary(self.challenge_transcript_hash.to_vec()),
            Value::Binary(self.receipt_sig.to_vec()),
        ];
        fields.extend(self.session.to_values()?);
        encode_fields(&fields)
    }

    /// Decode one strict positional grant frame.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        let fields = decode_fields(buf, "key login grant", GRANT_LEN)?;
        expect_tag(&fields, KEY_LOGIN_GRANT_TAG, "key login grant")?;
        Ok(Self {
            username: field_str(fields[1], "key login grant", "username")?,
            kid: field_str(fields[2], "key login grant", "kid")?,
            session_signing_key: UserPublicKey::from_bytes(field_bin_exact::<32>(
                fields[3],
                "key login grant",
                "session_signing_key",
            )?),
            audience: field_str(fields[4], "key login grant", "audience")?,
            server_identity_key: field_bin_exact::<32>(
                fields[5],
                "key login grant",
                "server_identity_key",
            )?,
            server_identity_version: field_u64(
                fields[6],
                "key login grant",
                "server_identity_version",
            )?,
            challenge_transcript_hash: field_bin_exact::<32>(
                fields[7],
                "key login grant",
                "challenge_transcript_hash",
            )?,
            receipt_sig: field_bin_exact::<64>(fields[8], "key login grant", "receipt_sig")?,
            session: SessionGrant::from_values(&fields, 9, "key login grant")?,
        })
    }
}
