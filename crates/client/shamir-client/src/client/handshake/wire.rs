use serde::{ser::SerializeStruct, Deserialize, Serialize};
use shamir_transport_tcp::framing::FrameError;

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

/// Placeholder for a retired positional slot in the authorization response.
#[derive(Default)]
struct RetiredSlot;

impl<'de> Deserialize<'de> for RetiredSlot {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_ignored_any(serde::de::IgnoredAny)?;
        Ok(Self)
    }
}

#[derive(Deserialize)]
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
    #[serde(default)]
    _retired_slot_a: RetiredSlot,
    #[serde(default)]
    _retired_slot_b: RetiredSlot,
    #[serde(default)]
    pub server_query_version: u8,
    #[serde(default)]
    pub rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
    #[serde(default)]
    pub kdf_upgrade_required: Option<bool>,
    #[serde(default)]
    pub dictionaries: Vec<shamir_connect::common::wire::RepoDictionarySnapshot>,
}

impl Serialize for WireAuthOk {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("WireAuthOk", 11)?;
        s.serialize_field(
            "server_signature",
            &serde_bytes::Bytes::new(&self.server_signature),
        )?;
        s.serialize_field(
            "server_pub_key",
            &serde_bytes::Bytes::new(&self.server_pub_key),
        )?;
        s.serialize_field("identity_sig", &serde_bytes::Bytes::new(&self.identity_sig))?;
        s.serialize_field("session_id", &serde_bytes::Bytes::new(&self.session_id))?;
        s.serialize_field("expires_at_ns", &self.expires_at_ns)?;
        s.serialize_field("retired_slot_a", &serde_bytes::Bytes::new(&[]))?;
        s.serialize_field("retired_slot_b", &0u64)?;
        s.serialize_field("server_query_version", &self.server_query_version)?;
        s.serialize_field("rotation_in_progress", &self.rotation_in_progress)?;
        s.serialize_field("kdf_upgrade_required", &self.kdf_upgrade_required)?;
        s.serialize_field("dictionaries", &self.dictionaries)?;
        s.end()
    }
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
        crate::error::decode_strict(&self.frame)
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
    let head: Head = crate::error::decode_strict(bytes)?;
    Ok(WireAuthOkEnvelope {
        server_pub_key: head.0,
        frame: bytes.to_vec(),
    })
}

/// A reply that was due during a login. A silent close there is the server
/// refusing the login, at `stage`.
pub(crate) fn login_reply_error(
    what: &'static str,
    stage: &'static str,
    error: FrameError,
) -> crate::error::ClientError {
    match error {
        FrameError::PeerEof | FrameError::PeerClose => crate::error::ClientError::handshake_with(
            format!("login refused {stage}"),
            shamir_connect::Error::LoginRefused,
        ),
        other => crate::error::ClientError::transport(what, other),
    }
}
