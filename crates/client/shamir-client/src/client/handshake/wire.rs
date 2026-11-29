use serde::{Deserialize, Serialize};

use crate::client::session::entry::resume_security::{
    deserialize_resume_ticket, ProtectedResumeBuffer,
};

#[derive(Serialize, Deserialize)]
pub(crate) struct WireAuthInit {
    pub user: String,
    #[serde(with = "serde_bytes")]
    pub client_nonce: Vec<u8>,
    pub binding_mode: u8,
    pub version: u8,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WireChallenge {
    #[serde(with = "serde_bytes")]
    pub salt: Vec<u8>,
    pub memory_kb: u32,
    pub time: u32,
    pub parallelism: u32,
    pub argon2_version: u8,
    #[serde(with = "serde_bytes")]
    pub server_nonce: Vec<u8>,
    #[serde(default, with = "serde_bytes")]
    pub server_pub_key: Vec<u8>,
    #[serde(default, with = "serde_bytes")]
    pub challenge_sig: Vec<u8>,
    #[serde(default, with = "serde_bytes")]
    pub challenge_rotation: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WireClientProof {
    #[serde(with = "serde_bytes")]
    pub client_proof: Vec<u8>,
}

/// Sent by the client as the first frame when resuming a session via ticket.
#[derive(Serialize)]
pub(crate) struct WireResumeInit<'a> {
    #[serde(with = "serde_bytes")]
    pub ticket: &'a [u8],
    #[serde(with = "serde_bytes")]
    pub client_nonce: Vec<u8>,
    pub binding_mode: u8,
}

/// Sent by the client as the FIRST frame when resuming with identity
/// verification (RV-CLIENT-DE75ADDD): asks the server to prove its pinned
/// Ed25519 identity before the bearer ticket is disclosed.
#[derive(Serialize)]
pub(crate) struct WireResumeProofInit {
    #[serde(with = "serde_bytes")]
    pub client_nonce: Vec<u8>,
}

/// Server answer to [`WireResumeProofInit`]: current identity pub key plus
/// an Ed25519 signature over `RESUME_PROOF_V1 || client_nonce || exporter`.
#[derive(Deserialize)]
pub(crate) struct WireResumeProofOk {
    #[serde(with = "serde_bytes")]
    pub server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub signature: Vec<u8>,
}

/// Server response to a successful [`WireResumeInit`].
#[derive(Deserialize)]
pub(crate) struct WireResumeOk {
    #[serde(with = "serde_bytes")]
    pub session_id: Vec<u8>,
    pub expires_at_ns: u64,
    #[serde(default, deserialize_with = "deserialize_resume_ticket")]
    pub resumption_ticket: ProtectedResumeBuffer,
    #[serde(default)]
    pub resumption_expires_at_ns: u64,
    #[serde(default)]
    pub server_query_version: u8,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WireAuthOk {
    #[serde(with = "serde_bytes")]
    pub server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub session_id: Vec<u8>,
    pub expires_at_ns: u64,
    #[serde(default, with = "serde_bytes")]
    pub resumption_ticket: Vec<u8>,
    #[serde(default)]
    pub resumption_expires_at_ns: u64,
    #[serde(default)]
    pub server_query_version: u8,
    #[serde(default)]
    pub rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
    #[serde(default)]
    pub kdf_upgrade_required: Option<bool>,
}

pub(crate) struct WireAuthOkEnvelope {
    pub server_pub_key: Vec<u8>,
    frame: Vec<u8>,
}

impl WireAuthOkEnvelope {
    pub(crate) fn ensure_continuity(
        &self,
        server_pub_key: &[u8; 32],
    ) -> Result<(), crate::error::ClientError> {
        if self.server_pub_key.as_slice() != server_pub_key {
            return Err(crate::error::ClientError::handshake_with(
                "server identity continuity failure",
                shamir_connect::Error::ServerIdentityChanged,
            ));
        }
        Ok(())
    }

    pub(crate) fn parse_recovery(self) -> Result<WireAuthOk, crate::error::ClientError> {
        Ok(rmp_serde::from_slice(&self.frame)?)
    }
}

pub(crate) fn decode_auth_ok_envelope(
    bytes: &[u8],
) -> Result<WireAuthOkEnvelope, crate::error::ClientError> {
    // `auth_ok` is a positional array (see `WireAuthOk`): the key is element 1 and the
    // length varies with the defaulted tail, so only the leading elements are read.
    struct Head(Vec<u8>);
    impl<'de> Deserialize<'de> for Head {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct HeadVisitor;
            impl<'de> serde::de::Visitor<'de> for HeadVisitor {
                type Value = Head;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("an auth_ok array")
                }

                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> Result<Head, A::Error> {
                    seq.next_element::<serde::de::IgnoredAny>()?
                        .ok_or_else(|| serde::de::Error::invalid_length(0, &self))?;
                    let key = seq
                        .next_element::<serde_bytes::ByteBuf>()?
                        .ok_or_else(|| serde::de::Error::invalid_length(1, &self))?;
                    while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                    Ok(Head(key.into_vec()))
                }
            }
            deserializer.deserialize_seq(HeadVisitor)
        }
    }
    let head: Head = rmp_serde::from_slice(bytes)?;
    Ok(WireAuthOkEnvelope {
        server_pub_key: head.0,
        frame: bytes.to_vec(),
    })
}
