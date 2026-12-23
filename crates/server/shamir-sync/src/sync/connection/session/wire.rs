//! Wire view of `auth_init`, `challenge`, `client_proof`, `auth_ok` —
//! these match the shapes used by the transport-tcp e2e test, kept
//! transport-binding-local.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use shamir_connect::common::wire::RotationInProgressWire;

#[derive(Serialize, Deserialize)]
pub struct AuthInit {
    pub user: String,
    #[serde(with = "serde_bytes")]
    pub client_nonce: Vec<u8>,
    pub binding_mode: u8,
    pub version: u8,
}

#[derive(Serialize, Deserialize)]
pub struct ChallengeV2 {
    #[serde(with = "serde_bytes")]
    pub salt: Vec<u8>,
    pub memory_kb: u32,
    pub time: u32,
    pub parallelism: u32,
    pub argon2_version: u8,
    #[serde(with = "serde_bytes")]
    pub server_nonce: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub challenge_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub challenge_rotation: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
pub struct ClientProof {
    #[serde(with = "serde_bytes")]
    pub client_proof: Vec<u8>,
}

#[derive(Deserialize)]
pub struct AuthOk {
    #[serde(with = "serde_bytes")]
    pub server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub session_id: Vec<u8>,
    pub expires_at_ns: u64,
    /// Optional resumption ticket — when present, the client may
    /// reconnect later (within the TTL) without re-running Argon2id.
    /// Wire-encoded form per spec §5.4 / SESSION_RESUMPTION.
    /// Always present on the wire (empty Vec when no ticket issued);
    /// positional msgpack — omitting a field shifts array indices.
    #[serde(default, with = "serde_bytes")]
    pub resumption_ticket: Vec<u8>,
    /// Absolute (unix nanos) expiry of the ticket above. `0` when no
    /// ticket was issued. Always present (positional msgpack).
    #[serde(default)]
    pub resumption_expires_at_ns: u64,
    /// Max query-language version this server supports. `0` means the
    /// server predates query-lang negotiation. Always present on the wire
    /// (positional msgpack — omitting a non-trailing field shifts array
    /// indices and breaks the client decode).
    #[serde(default)]
    pub server_query_version: u8,
    /// Orphan recovery payload during an identity-rotation overlap.
    #[serde(default)]
    pub rotation_in_progress: Option<RotationInProgressWire>,
    /// Ask the client to upgrade stored KDF parameters when necessary.
    #[serde(default)]
    pub kdf_upgrade_required: Option<bool>,
    /// Per-repo dictionary snapshots at authorization (delivery §1).
    /// Always present on the wire (positional msgpack).
    #[serde(default)]
    pub dictionaries: Vec<shamir_connect::common::wire::RepoDictionarySnapshot>,
}

impl Serialize for AuthOk {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        // Positional msgpack: every member is always present (nil / empty
        // when unused) so the client reads one fixed 11-slot layout.
        let mut state = serializer.serialize_struct("AuthOk", 11)?;
        state.serialize_field(
            "server_signature",
            serde_bytes::Bytes::new(&self.server_signature),
        )?;
        state.serialize_field(
            "server_pub_key",
            serde_bytes::Bytes::new(&self.server_pub_key),
        )?;
        state.serialize_field("identity_sig", serde_bytes::Bytes::new(&self.identity_sig))?;
        state.serialize_field("session_id", serde_bytes::Bytes::new(&self.session_id))?;
        state.serialize_field("expires_at_ns", &self.expires_at_ns)?;
        state.serialize_field(
            "resumption_ticket",
            serde_bytes::Bytes::new(&self.resumption_ticket),
        )?;
        state.serialize_field("resumption_expires_at_ns", &self.resumption_expires_at_ns)?;
        state.serialize_field("server_query_version", &self.server_query_version)?;
        state.serialize_field("rotation_in_progress", &self.rotation_in_progress)?;
        state.serialize_field("kdf_upgrade_required", &self.kdf_upgrade_required)?;
        state.serialize_field("dictionaries", &self.dictionaries)?;
        state.end()
    }
}
