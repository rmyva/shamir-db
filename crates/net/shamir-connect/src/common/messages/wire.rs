//! Shared wire views used by BOTH the client and server flows.
//!
//! These live in `common` (not behind the `server` feature) so the
//! standalone `client` feature builds without server code
//! (RV-CONNECT-FED6910E). The `server` modules re-export them so all
//! existing `server::<module>::` paths keep working.

use serde::de::Error as DeError;
use serde::ser::{Error as SerError, SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::common::bootstrap_message::build_bootstrap_input;
use crate::common::crypto::Ed25519Keypair;
use crate::common::error::Error;
use crate::common::kdf_params::KdfParams;
use crate::common::msgpack_extent;
use crate::common::time::UnixNanos;
use crate::common::types::{limits, TransportKind};
use crate::common::username::NormalizedUsername;

/// Wire view: client → server `bootstrap_hello`.
#[derive(Debug, Clone)]
pub struct BootstrapHello {
    /// 32-byte CSPRNG nonce — anti-replay for the challenge.
    pub client_nonce: [u8; 32],
}

/// Wire view: server → client `bootstrap_challenge`.
#[derive(Debug, Clone)]
pub struct BootstrapChallenge {
    /// Current Ed25519 server public key.
    pub server_pub_key: [u8; 32],
    /// Server wall-clock unix nanos (client validates `abs(now - server_time) ≤ 60s`).
    pub server_time_ns: u64,
    /// Ed25519 signature over `build_bootstrap_input(...)`.
    pub identity_sig_bootstrap: [u8; 64],
}

/// Wire view: client → server `bootstrap` (the actual create-superuser).
///
/// Custom [`Debug`] impl redacts `token` and `server_key` — both are raw
/// crypto secrets (the operator-issued bootstrap token and the SCRAM server
/// key) and must never appear in `{:?}`-style logging.
pub struct BootstrapRequest {
    /// 32-byte token from operator (out-of-band channel).
    pub token: Zeroizing<[u8; 32]>,
    /// Username (post-NFC + UsernameCaseMapped).
    pub user: NormalizedUsername,
    /// Per-user salt.
    pub salt: [u8; limits::SALT_BYTES],
    /// Stored key (= SHA256(client_key)).
    pub stored_key: [u8; 32],
    /// Server key (= HMAC(salted_password, "Server Key")).
    pub server_key: Zeroizing<[u8; 32]>,
    /// KDF parameters used.
    pub kdf_params: KdfParams,
}

impl core::fmt::Debug for BootstrapRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BootstrapRequest")
            .field("token", &"<REDACTED>")
            .field("user", &self.user)
            .field("salt", &self.salt)
            .field("stored_key", &self.stored_key)
            .field("server_key", &"<REDACTED>")
            .field("kdf_params", &self.kdf_params)
            .finish()
    }
}

/// Server-side compatibility wrapper; prefer [`try_make_bootstrap_challenge`].
///
/// # Panics
/// Panics if the system clock is invalid.
pub fn make_bootstrap_challenge(
    server_keypair: &Ed25519Keypair,
    transport_kind: TransportKind,
    tls_exporter: &[u8; 32],
    hello: &BootstrapHello,
) -> BootstrapChallenge {
    try_make_bootstrap_challenge(server_keypair, transport_kind, tls_exporter, hello)
        .expect("system clock failure")
}

/// Build a bootstrap challenge, propagating system clock failure.
pub fn try_make_bootstrap_challenge(
    server_keypair: &Ed25519Keypair,
    transport_kind: TransportKind,
    tls_exporter: &[u8; 32],
    hello: &BootstrapHello,
) -> crate::common::error::Result<BootstrapChallenge> {
    let server_pub = server_keypair.public_bytes();
    let server_time_ns = UnixNanos::try_now()?.as_u64();
    let payload = build_bootstrap_input(
        &server_pub,
        transport_kind,
        tls_exporter,
        &hello.client_nonce,
        server_time_ns,
    );
    let sig = server_keypair.sign(&payload);
    Ok(BootstrapChallenge {
        server_pub_key: server_pub,
        server_time_ns,
        identity_sig_bootstrap: sig,
    })
}

/// Wire view: client → server `changePassword` body.
#[derive(Debug, Clone)]
pub struct ChangePwRequest {
    /// SCRAM proof recovered from the OLD password.
    pub client_proof_old: [u8; 32],
    /// New per-user salt (CSPRNG).
    pub new_salt: [u8; limits::SALT_BYTES],
    /// New stored_key = SHA256(HMAC(new_salted_pw, "Client Key")).
    pub new_stored_key: [u8; 32],
    /// New server_key = HMAC(new_salted_pw, "Server Key").
    pub new_server_key: [u8; 32],
}

/// Wire view: `identity_rotation` event sent over the active session bus.
#[derive(Debug, Clone)]
pub struct IdentityRotationEvent {
    /// Old Ed25519 public key.
    pub old_pub: [u8; 32],
    /// New Ed25519 public key.
    pub new_pub: [u8; 32],
    /// End of overlap.
    pub transition_until_ns: u64,
    /// Full session id of the recipient (spec HIGH-5 fix — full 32 bytes).
    pub recipient_session_id: [u8; 32],
    /// Ed25519 signature by previous priv over the canonical input.
    pub signed_by_old: [u8; 64],
}

/// Positional challenge-identity rotation chain (exactly three MessagePack elements).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRotationWire {
    /// Previously pinned public key (32-byte MessagePack bin).
    #[serde(with = "serde_bytes")]
    pub previous_pub: Vec<u8>,
    /// End of the overlap in Unix nanoseconds.
    pub transition_until_ns: u64,
    /// Proof by the previous key (64-byte MessagePack bin).
    #[serde(with = "serde_bytes")]
    pub rotation_proof: Vec<u8>,
}

impl ChallengeRotationWire {
    /// Encode as a positional three-element MessagePack array.
    pub fn encode(&self) -> crate::common::error::Result<Vec<u8>> {
        if self.previous_pub.len() != 32 || self.rotation_proof.len() != 64 {
            return Err(crate::common::error::Error::ChallengeLayout);
        }
        rmp_serde::to_vec(self).map_err(|_| crate::common::error::Error::ChallengeLayout)
    }

    /// Encode as a MessagePack bin holding the inner three-element array.
    pub fn encode_bin(&self) -> crate::common::error::Result<Vec<u8>> {
        let inner = self.encode()?;
        rmp_serde::to_vec(&serde_bytes::Bytes::new(&inner))
            .map_err(|_| crate::common::error::Error::ChallengeLayout)
    }

    /// Decode bin-wrapped challenge rotation payload.
    pub fn decode_bin(bytes: &[u8]) -> crate::common::error::Result<Self> {
        if !matches!(bytes.first(), Some(0xc4..=0xc6)) {
            return Err(crate::common::error::Error::ChallengeLayout);
        }
        let inner: serde_bytes::ByteBuf = rmp_serde::from_slice(bytes)
            .map_err(|_| crate::common::error::Error::ChallengeLayout)?;
        if inner.is_empty() {
            return Err(crate::common::error::Error::ChallengeLayout);
        }
        Self::decode(&inner)
    }

    /// Decode only the exact marker-level positional wire layout.
    pub fn decode(bytes: &[u8]) -> crate::common::error::Result<Self> {
        fn byte(input: &[u8], pos: &mut usize) -> Option<u8> {
            let value = *input.get(*pos)?;
            *pos = pos.checked_add(1)?;
            Some(value)
        }
        fn take<'a>(input: &'a [u8], pos: &mut usize, len: usize) -> Option<&'a [u8]> {
            let end = pos.checked_add(len)?;
            let value = input.get(*pos..end)?;
            *pos = end;
            Some(value)
        }
        fn bin<'a>(input: &'a [u8], pos: &mut usize, expected: usize) -> Option<&'a [u8]> {
            let marker = byte(input, pos)?;
            let len = match marker {
                0xc4 => usize::from(byte(input, pos)?),
                0xc5 => usize::from(u16::from_be_bytes(take(input, pos, 2)?.try_into().ok()?)),
                0xc6 => usize::try_from(u32::from_be_bytes(take(input, pos, 4)?.try_into().ok()?))
                    .ok()?,
                _ => return None,
            };
            if len != expected {
                return None;
            }
            take(input, pos, len)
        }
        fn uint(input: &[u8], pos: &mut usize) -> Option<u64> {
            match byte(input, pos)? {
                n @ 0x00..=0x7f => Some(u64::from(n)),
                0xcc => Some(u64::from(byte(input, pos)?)),
                0xcd => Some(u64::from(u16::from_be_bytes(
                    take(input, pos, 2)?.try_into().ok()?,
                ))),
                0xce => Some(u64::from(u32::from_be_bytes(
                    take(input, pos, 4)?.try_into().ok()?,
                ))),
                0xcf => Some(u64::from_be_bytes(take(input, pos, 8)?.try_into().ok()?)),
                _ => None,
            }
        }

        let invalid = || Error::ChallengeLayout;
        let mut pos = 0usize;
        let marker = byte(bytes, &mut pos).ok_or_else(invalid)?;
        let count = match marker {
            0x90..=0x9f => usize::from(marker & 0x0f),
            0xdc => usize::from(u16::from_be_bytes(
                take(bytes, &mut pos, 2)
                    .ok_or_else(invalid)?
                    .try_into()
                    .map_err(|_| invalid())?,
            )),
            0xdd => usize::try_from(u32::from_be_bytes(
                take(bytes, &mut pos, 4)
                    .ok_or_else(invalid)?
                    .try_into()
                    .map_err(|_| invalid())?,
            ))
            .map_err(|_| invalid())?,
            _ => return Err(invalid()),
        };
        if count != 3 {
            return Err(invalid());
        }
        let previous_pub = bin(bytes, &mut pos, 32).ok_or_else(invalid)?.to_vec();
        let transition_until_ns = uint(bytes, &mut pos).ok_or_else(invalid)?;
        let rotation_proof = bin(bytes, &mut pos, 64).ok_or_else(invalid)?.to_vec();
        if pos != bytes.len() {
            return Err(invalid());
        }
        Ok(Self {
            previous_pub,
            transition_until_ns,
            rotation_proof,
        })
    }

    /// Check byte field lengths and convert to the validated payload.
    pub fn into_payload(self) -> crate::common::error::Result<ChallengeRotationPayload> {
        Ok(ChallengeRotationPayload {
            previous_pub: self
                .previous_pub
                .try_into()
                .map_err(|_| crate::common::error::Error::ChallengeLayout)?,
            transition_until_ns: self.transition_until_ns,
            rotation_proof: self
                .rotation_proof
                .try_into()
                .map_err(|_| crate::common::error::Error::ChallengeLayout)?,
        })
    }
}

/// Validated challenge rotation chain payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChallengeRotationPayload {
    /// Previous public identity key.
    pub previous_pub: [u8; 32],
    /// Overlap deadline in Unix nanoseconds.
    pub transition_until_ns: u64,
    /// Previous-key signature over the rotation chain.
    pub rotation_proof: [u8; 64],
}

/// Wire view: `rotation_in_progress` payload embedded in `auth_ok` for
/// offline-client orphan recovery (spec §6.5 + diagram 05 Part B step 70).
///
/// Spec §6.5 NORMATIVE 4-field schema:
/// ```text
/// rotation_in_progress: {
///     previous_pub,
///     identity_sig_previous,  // Ed25519 sig by previous_priv over SAME identity_input
///     transition_until_ns,
///     rotation_proof          // Ed25519 sig by previous_priv over rotation chain
/// }
/// ```
#[derive(Debug, Clone)]
pub struct RotationInProgressPayload {
    /// Old Ed25519 pub.
    pub previous_pub: [u8; 32],
    /// Ed25519 signature by previous_priv over the **same byte-exact**
    /// `identity_input` that current_priv signed for `identity_sig`. Allows
    /// orphan client to verify mutual auth against its old pin (spec §6.5
    /// step 3 / diagram 05 Part B step 75).
    pub identity_sig_previous: [u8; 64],
    /// End of overlap.
    pub transition_until_ns: u64,
    /// Ed25519 signature by previous priv over the
    /// `(previous_pub, current_pub, transition_until_ns)` rotation chain.
    pub rotation_proof: [u8; 64],
}

/// Serde wire form of [`RotationInProgressPayload`]: fixed-size arrays travel
/// as `Vec<u8>` (serde has no `Deserialize` for `[u8; 64]`) and are
/// length-checked by [`RotationInProgressWire::into_payload`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RotationInProgressWire {
    /// Previous server public identity key (32 bytes).
    #[serde(with = "serde_bytes")]
    pub previous_pub: Vec<u8>,
    /// Previous identity signature (64 bytes).
    #[serde(with = "serde_bytes")]
    pub identity_sig_previous: Vec<u8>,
    /// Unix-nanosecond end of the identity transition window.
    pub transition_until_ns: u64,
    /// Rotation proof signature (64 bytes).
    #[serde(with = "serde_bytes")]
    pub rotation_proof: Vec<u8>,
}

impl From<&RotationInProgressPayload> for RotationInProgressWire {
    fn from(p: &RotationInProgressPayload) -> Self {
        Self {
            previous_pub: p.previous_pub.to_vec(),
            identity_sig_previous: p.identity_sig_previous.to_vec(),
            transition_until_ns: p.transition_until_ns,
            rotation_proof: p.rotation_proof.to_vec(),
        }
    }
}

impl RotationInProgressWire {
    /// `None` when any fixed-size field has the wrong length.
    pub fn into_payload(self) -> Option<RotationInProgressPayload> {
        Some(RotationInProgressPayload {
            previous_pub: self.previous_pub.try_into().ok()?,
            identity_sig_previous: self.identity_sig_previous.try_into().ok()?,
            transition_until_ns: self.transition_until_ns,
            rotation_proof: self.rotation_proof.try_into().ok()?,
        })
    }
}

/// Decode-side caps for one repo dictionary snapshot (field-id-dictionary-
/// delivery §1): the entry list is additionally bounded by the transport
/// frame budget and the repo dump cap; these keep a single snapshot from
/// staging an unbounded vector.
pub mod dictionary_caps {
    /// Maximum entries per repo snapshot.
    pub const MAX_ENTRIES: usize = 1 << 20;
    /// Maximum registered spelling length in bytes (mirrors the interner
    /// registration quota).
    pub const MAX_NAME_BYTES: usize = 256;
    /// `Inc` = opaque BIN16 dictionary-instance token.
    pub const INC_BYTES: usize = 16;
}

/// One repo's dictionary snapshot delivered at authorization
/// (field-id-dictionary-delivery §1; numeric positional map, no named
/// surface):
///
/// ```text
/// {0:database, 1:repo, 2:Inc BIN16, 3:watermark U, 4:complete Bool,
///  5:[[F, name]…] sorted by F ascending}
/// ```
///
/// - `complete=false` ⇒ `entries` MUST be empty (`Inc` and `watermark`
///   stay accurate); the client bootstraps that repo with control op 60.
/// - `watermark` is the contiguous id prefix `W` of this `Inc` (0 if the
///   dictionary is empty).
/// - Entries are the registered spellings only — no guest strings, no
///   language-dictionary members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoDictionarySnapshot {
    /// Database the repo belongs to.
    pub database: String,
    /// Repo name; one snapshot per authorized repo.
    pub repo: String,
    /// `Inc` of the live dictionary (BIN16).
    pub incarnation: [u8; dictionary_caps::INC_BYTES],
    /// Contiguous watermark `W` within this `Inc`.
    pub watermark: u64,
    /// `false` ⇒ entries omitted, refetch via control op 60.
    pub complete: bool,
    /// `[F, name]` pairs, strictly ascending by `F`; empty when
    /// `complete == false`.
    pub entries: Vec<(u64, String)>,
}

impl RepoDictionarySnapshot {
    /// Decode one complete snapshot value: exactly one MessagePack map with
    /// no trailing bytes (field-id-wire §A closed DTOs), bounded by the
    /// shared wire input and nesting caps. Member-level checks (closed keys
    /// 0..=5, BIN16 `Inc`, sorted unique entries) run in the `Deserialize`
    /// impl.
    pub fn from_msgpack(bytes: &[u8]) -> crate::common::error::Result<Self> {
        let Some(len) = msgpack_extent::scan_depth(bytes) else {
            return Err(Error::Encoding(
                "dictionary snapshot decode: malformed, truncated, oversized or over-deep msgpack"
                    .to_owned(),
            ));
        };
        if len != bytes.len() {
            return Err(Error::Encoding(format!(
                "dictionary snapshot decode: trailing bytes after {len} of {} bytes",
                bytes.len()
            )));
        }
        rmp_serde::from_slice(bytes)
            .map_err(|error| Error::Encoding(format!("dictionary snapshot decode: {error}")))
    }
}

/// MessagePack BIN wrapper (serde has no byte-array serializer for
/// `[u8; 16]` in the generic path).
struct DictionaryBin<'a>(&'a [u8]);

impl Serialize for DictionaryBin<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

impl Serialize for RepoDictionarySnapshot {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.complete && !self.entries.is_empty() {
            return Err(SerError::custom(
                "incomplete dictionary snapshot must omit entries (member 5)",
            ));
        }
        if self.entries.len() > dictionary_caps::MAX_ENTRIES {
            return Err(SerError::custom(
                "dictionary snapshot exceeds the entry cap (member 5)",
            ));
        }
        let mut map = serializer.serialize_map(Some(6))?;
        map.serialize_entry(&0u8, &self.database)?;
        map.serialize_entry(&1u8, &self.repo)?;
        map.serialize_entry(&2u8, &DictionaryBin(&self.incarnation))?;
        map.serialize_entry(&3u8, &self.watermark)?;
        map.serialize_entry(&4u8, &self.complete)?;
        map.serialize_entry(&5u8, &SnapshotEntries(&self.entries))?;
        map.end()
    }
}

struct SnapshotEntries<'a>(&'a [(u64, String)]);

impl Serialize for SnapshotEntries<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for (id, name) in self.0 {
            seq.serialize_element(&(id, name))?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for RepoDictionarySnapshot {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(SnapshotVisitor)
    }
}

struct SnapshotVisitor;

impl<'de> serde::de::Visitor<'de> for SnapshotVisitor {
    type Value = RepoDictionarySnapshot;

    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(
            "dictionary snapshot {0:database, 1:repo, 2:Inc BIN16, 3:watermark, 4:complete, 5:entries}",
        )
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut database = None;
        let mut repo = None;
        let mut incarnation = None;
        let mut watermark = None;
        let mut complete = None;
        let mut entries = None;
        while let Some(key) = map.next_key::<SnapshotMember>()? {
            macro_rules! once {
                ($slot:ident, $member:literal, $ty:ty) => {{
                    if $slot.is_some() {
                        return Err(DeError::custom(concat!(
                            "duplicate dictionary snapshot member ",
                            $member
                        )));
                    }
                    $slot = Some(map.next_value::<$ty>()?);
                }};
            }
            match key.0 {
                0 => once!(database, "0 (database)", String),
                1 => once!(repo, "1 (repo)", String),
                2 => {
                    if incarnation.is_some() {
                        return Err(DeError::custom(
                            "duplicate dictionary snapshot member 2 (Inc)",
                        ));
                    }
                    incarnation = Some(map.next_value::<SnapshotInc>()?.0);
                }
                3 => once!(watermark, "3 (watermark)", u64),
                4 => once!(complete, "4 (complete)", bool),
                5 => {
                    if entries.is_some() {
                        return Err(DeError::custom(
                            "duplicate dictionary snapshot member 5 (entries)",
                        ));
                    }
                    entries = Some(map.next_value::<SnapshotEntryList>()?.0);
                }
                _ => {
                    return Err(DeError::custom(
                        "invalid dictionary snapshot member (0..=5)",
                    ))
                }
            }
        }
        let database = database
            .ok_or_else(|| DeError::custom("dictionary snapshot missing member 0 (database)"))?;
        let repo =
            repo.ok_or_else(|| DeError::custom("dictionary snapshot missing member 1 (repo)"))?;
        let incarnation = incarnation
            .ok_or_else(|| DeError::custom("dictionary snapshot missing member 2 (Inc)"))?;
        let watermark = watermark
            .ok_or_else(|| DeError::custom("dictionary snapshot missing member 3 (watermark)"))?;
        let complete = complete
            .ok_or_else(|| DeError::custom("dictionary snapshot missing member 4 (complete)"))?;
        let entries = entries.unwrap_or_default();
        if !complete && !entries.is_empty() {
            return Err(DeError::custom(
                "dictionary snapshot member 5 must be empty when member 4 (complete) is false",
            ));
        }
        if entries.len() > dictionary_caps::MAX_ENTRIES {
            return Err(DeError::custom(
                "dictionary snapshot member 5 exceeds the entry cap",
            ));
        }
        let mut previous = 0u64;
        let mut names = std::collections::BTreeSet::new();
        for (id, name) in &entries {
            let id = *id;
            if id == 0 {
                return Err(DeError::custom(
                    "dictionary snapshot member 5: entry id must be nonzero",
                ));
            }
            if id <= previous {
                return Err(DeError::custom(
                    "dictionary snapshot member 5: entries must be strictly ascending by id",
                ));
            }
            previous = id;
            if name.is_empty() || name.len() > dictionary_caps::MAX_NAME_BYTES {
                return Err(DeError::custom(
                    "dictionary snapshot member 5: name length out of range",
                ));
            }
            if !names.insert(name.clone()) {
                return Err(DeError::custom(
                    "dictionary snapshot member 5: duplicate name (bijection required)",
                ));
            }
        }
        Ok(RepoDictionarySnapshot {
            database,
            repo,
            incarnation,
            watermark,
            complete,
            entries,
        })
    }
}

/// Member-2 `Inc`, read strictly as BIN16. Asking for bytes (not a sequence)
/// keeps every deserializer working: `rmpv` values refuse BIN as a sequence.
struct SnapshotInc([u8; dictionary_caps::INC_BYTES]);

impl<'de> Deserialize<'de> for SnapshotInc {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IncVisitor;
        impl serde::de::Visitor<'_> for IncVisitor {
            type Value = SnapshotInc;

            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("dictionary snapshot member 2 (Inc) as a 16-byte bin")
            }

            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                v.try_into().map(SnapshotInc).map_err(|_| {
                    E::custom("dictionary snapshot member 2 (Inc) must be a 16-byte bin")
                })
            }
        }
        deserializer.deserialize_bytes(IncVisitor)
    }
}

/// Unsigned member-key reader for the snapshot map; signed, string and
/// byte keys are refused so a named frame can never alias a member.
struct SnapshotMember(u64);

impl<'de> Deserialize<'de> for SnapshotMember {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MemberVisitor;
        impl<'de> serde::de::Visitor<'de> for MemberVisitor {
            type Value = SnapshotMember;

            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("an unsigned numeric member key")
            }

            fn visit_u8<E: serde::de::Error>(self, v: u8) -> Result<Self::Value, E> {
                Ok(SnapshotMember(u64::from(v)))
            }

            fn visit_u16<E: serde::de::Error>(self, v: u16) -> Result<Self::Value, E> {
                Ok(SnapshotMember(u64::from(v)))
            }

            fn visit_u32<E: serde::de::Error>(self, v: u32) -> Result<Self::Value, E> {
                Ok(SnapshotMember(u64::from(v)))
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(SnapshotMember(v))
            }

            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(DeError::custom("named member key refused"))
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(DeError::custom("signed member key refused"))
            }
        }
        deserializer.deserialize_any(MemberVisitor)
    }
}

/// Member-5 entry list with per-entry admission caps.
struct SnapshotEntryList(Vec<(u64, String)>);

impl<'de> Deserialize<'de> for SnapshotEntryList {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entries = Vec::<(u64, String)>::deserialize(deserializer)?;
        if entries.len() > dictionary_caps::MAX_ENTRIES {
            return Err(DeError::custom(
                "dictionary snapshot member 5 exceeds the entry cap",
            ));
        }
        Ok(SnapshotEntryList(entries))
    }
}
