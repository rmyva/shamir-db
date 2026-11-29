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
    #[serde(default, with = "serde_bytes", skip_serializing_if = "Vec::is_empty")]
    pub server_pub_key: Vec<u8>,
    #[serde(default, with = "serde_bytes", skip_serializing_if = "Vec::is_empty")]
    pub challenge_sig: Vec<u8>,
    #[serde(default, with = "serde_bytes", skip_serializing_if = "Vec::is_empty")]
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
    pub server_signature: Vec<u8>,
    pub server_pub_key: Vec<u8>,
    pub identity_sig: Vec<u8>,
    pub session_id: Vec<u8>,
    pub expires_at_ns: u64,
    pub resumption_ticket: Vec<u8>,
    pub resumption_expires_at_ns: u64,
    pub server_query_version: u8,
    pub kdf_upgrade_required: Option<bool>,
    rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
}

impl WireAuthOkEnvelope {
    pub(crate) fn parse_recovery(mut self) -> Result<WireAuthOk, crate::error::ClientError> {
        let rotation_in_progress = self.rotation_in_progress.take();
        Ok(WireAuthOk {
            server_signature: self.server_signature,
            server_pub_key: self.server_pub_key,
            identity_sig: self.identity_sig,
            session_id: self.session_id,
            expires_at_ns: self.expires_at_ns,
            resumption_ticket: self.resumption_ticket,
            resumption_expires_at_ns: self.resumption_expires_at_ns,
            server_query_version: self.server_query_version,
            rotation_in_progress,
            kdf_upgrade_required: self.kdf_upgrade_required,
        })
    }
}

pub(crate) fn decode_auth_ok_envelope(
    bytes: &[u8],
) -> Result<WireAuthOkEnvelope, crate::error::ClientError> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(with = "serde_bytes")]
        server_signature: Vec<u8>,
        #[serde(with = "serde_bytes")]
        server_pub_key: Vec<u8>,
        #[serde(with = "serde_bytes")]
        identity_sig: Vec<u8>,
        #[serde(with = "serde_bytes")]
        session_id: Vec<u8>,
        expires_at_ns: u64,
        #[serde(default, with = "serde_bytes")]
        resumption_ticket: Vec<u8>,
        #[serde(default)]
        resumption_expires_at_ns: u64,
        #[serde(default)]
        server_query_version: u8,
        #[serde(default)]
        rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
        #[serde(default)]
        kdf_upgrade_required: Option<bool>,
    }
    let head: Head = rmp_serde::from_slice(bytes)?;
    Ok(WireAuthOkEnvelope {
        server_signature: head.server_signature,
        server_pub_key: head.server_pub_key,
        identity_sig: head.identity_sig,
        session_id: head.session_id,
        expires_at_ns: head.expires_at_ns,
        resumption_ticket: head.resumption_ticket,
        resumption_expires_at_ns: head.resumption_expires_at_ns,
        server_query_version: head.server_query_version,
        kdf_upgrade_required: head.kdf_upgrade_required,
        rotation_in_progress: head.rotation_in_progress,
    })
}
