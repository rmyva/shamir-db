use serde::{Deserialize, Serialize};
use shamir_connect::client::handshake::{ServerChallenge, ServerChallengeV2};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::handshake::ChallengeView;
use shamir_connect::server::user_record::UserRecord;
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
pub struct WireAuthInit {
    pub user: String,
    #[serde(with = "serde_bytes")]
    pub client_nonce: Vec<u8>, // 32 bytes
    pub binding_mode: u8,
    pub version: u8,
}

#[derive(Serialize, Deserialize)]
pub struct ChallengeV2 {
    #[serde(with = "serde_bytes")]
    pub salt: Vec<u8>, // 16 bytes
    pub memory_kb: u32,
    pub time: u32,
    pub parallelism: u32,
    pub argon2_version: u8,
    #[serde(with = "serde_bytes")]
    pub server_nonce: Vec<u8>, // 32 bytes
    #[serde(with = "serde_bytes")]
    pub server_pub_key: Vec<u8>, // 32 bytes
    #[serde(with = "serde_bytes")]
    pub challenge_sig: Vec<u8>, // 64 bytes
    #[serde(with = "serde_bytes")]
    pub challenge_rotation: Vec<u8>,
}

impl ChallengeV2 {
    pub fn from_view(challenge: ChallengeView) -> Self {
        let challenge_rotation = challenge
            .challenge_rotation
            .map(|rotation| {
                shamir_connect::common::wire::ChallengeRotationWire {
                    previous_pub: rotation.previous_pub.to_vec(),
                    transition_until_ns: rotation.transition_until_ns,
                    rotation_proof: rotation.rotation_proof.to_vec(),
                }
                .encode()
                .expect("valid challenge rotation payload")
            })
            .unwrap_or_default();
        Self {
            salt: challenge.salt.to_vec(),
            memory_kb: challenge.kdf_params.memory_kb,
            time: challenge.kdf_params.time,
            parallelism: challenge.kdf_params.parallelism,
            argon2_version: challenge.kdf_params.argon2_version,
            server_nonce: challenge.server_nonce.to_vec(),
            server_pub_key: challenge
                .server_pub_key
                .expect("v2 challenge has identity key")
                .to_vec(),
            challenge_sig: challenge
                .challenge_sig
                .expect("v2 challenge has identity signature")
                .to_vec(),
            challenge_rotation,
        }
    }

    pub fn into_client_challenge(self) -> ServerChallengeV2 {
        let salt = self.salt.try_into().expect("16-byte challenge salt");
        let server_nonce = self.server_nonce.try_into().expect("32-byte server nonce");
        ServerChallengeV2 {
            challenge: ServerChallenge {
                salt,
                kdf_params: KdfParams {
                    memory_kb: self.memory_kb,
                    time: self.time,
                    parallelism: self.parallelism,
                    argon2_version: self.argon2_version,
                },
                server_nonce,
            },
            server_pub_key: Some(self.server_pub_key.try_into().expect("32-byte server key")),
            challenge_sig: Some(
                self.challenge_sig
                    .try_into()
                    .expect("64-byte challenge sig"),
            ),
            challenge_rotation: if self.challenge_rotation.is_empty() {
                None
            } else {
                Some(
                    shamir_connect::common::wire::ChallengeRotationWire::decode(
                        &self.challenge_rotation,
                    )
                    .expect("valid challenge rotation wire")
                    .into_payload()
                    .expect("valid challenge rotation payload"),
                )
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct WireClientProof {
    #[serde(with = "serde_bytes")]
    pub client_proof: Vec<u8>, // 32 bytes
}

#[derive(Serialize, Deserialize)]
pub struct WireAuthOk {
    #[serde(with = "serde_bytes")]
    pub server_signature: Vec<u8>, // 32
    #[serde(with = "serde_bytes")]
    pub server_pub_key: Vec<u8>, // 32
    #[serde(with = "serde_bytes")]
    pub identity_sig: Vec<u8>, // 64
    #[serde(with = "serde_bytes")]
    pub session_id: Vec<u8>, // 32
    pub expires_at_ns: u64,
}

pub fn fast_kdf() -> KdfParams {
    // Faster than the spec floor — deliberate for test runtime. Tests must
    // pass `validate_client_limits` on the client side.
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

pub fn make_user(password: &[u8]) -> (UserRecord, NormalizedUsername) {
    let username = NormalizedUsername::from_raw("alice").unwrap();
    let salt = [0x42u8; 16];
    let kdf = fast_kdf();
    let derived = DerivedKeys::derive(password, &salt, &kdf).unwrap();
    let mut server_key_z: Zeroizing<[u8; 32]> = Zeroizing::new([0u8; 32]);
    server_key_z.copy_from_slice(&derived.server_key[..]);
    let record = UserRecord {
        salt,
        stored_key: derived.stored_key,
        server_key: server_key_z,
        kdf_params: kdf,
        tickets_invalid_before_ns: 0,
    };
    (record, username)
}
