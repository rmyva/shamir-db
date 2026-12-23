use shamir_connect::client::handshake::{ClientHandshake, ServerChallenge, ServerChallengeV2};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;

#[derive(serde::Deserialize)]
pub(super) struct WireChallengeV2 {
    #[serde(with = "serde_bytes")]
    salt: Vec<u8>,
    memory_kb: u32,
    pub(super) time: u32,
    parallelism: u32,
    argon2_version: u8,
    #[serde(with = "serde_bytes")]
    server_nonce: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    challenge_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    challenge_rotation: Vec<u8>,
}

pub(super) fn decode_signed_challenge(
    bytes: &[u8],
    hs: &ClientHandshake,
) -> (WireChallengeV2, ServerChallengeV2) {
    let wire: WireChallengeV2 = rmp_serde::from_slice(bytes).expect("decode v2 challenge");
    let challenge = ServerChallenge {
        salt: wire.salt.as_slice().try_into().expect("salt is 16 bytes"),
        kdf_params: KdfParams {
            memory_kb: wire.memory_kb,
            time: wire.time,
            parallelism: wire.parallelism,
            argon2_version: wire.argon2_version,
        },
        server_nonce: wire
            .server_nonce
            .as_slice()
            .try_into()
            .expect("nonce is 32 bytes"),
    };
    let challenge_rotation = if wire.challenge_rotation.is_empty() {
        None
    } else {
        Some(
            shamir_connect::common::wire::ChallengeRotationWire::decode(&wire.challenge_rotation)
                .expect("decode challenge rotation")
                .into_payload()
                .expect("validate challenge rotation"),
        )
    };
    let signed_challenge = ServerChallengeV2 {
        challenge,
        server_pub_key: Some(
            wire.server_pub_key
                .as_slice()
                .try_into()
                .expect("public key is 32 bytes"),
        ),
        challenge_sig: Some(
            wire.challenge_sig
                .as_slice()
                .try_into()
                .expect("signature is 64 bytes"),
        ),
        challenge_rotation,
    };
    hs.verify_challenge_identity(&signed_challenge, UnixNanos::now().as_u64())
        .expect("verify signed challenge identity");
    (wire, signed_challenge)
}
