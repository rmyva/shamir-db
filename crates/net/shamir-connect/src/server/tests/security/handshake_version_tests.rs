//! The handshake transcript carries the version of the accepted hello: the v2
//! `auth_message` differs from the v1 one only in its final byte.

use crate::common::crypto::StoredKey;
use crate::common::kdf_params::KdfParams;
use crate::common::types::{BindingMode, TransportKind};
use crate::common::username::NormalizedUsername;
use crate::server::config::{ListenerPolicy, ServerSecrets};
use crate::server::handshake::{AuthInitView, ServerHandshake};
use crate::server::user_record::UserRecord;

#[test]
fn version_two_auth_message_differs_only_in_final_byte() {
    let secrets = ServerSecrets {
        server_secret: [0x42; 32],
        lockout_secret: [0xa5; 32],
    };
    let user = UserRecord {
        salt: [0x42; 16],
        stored_key: StoredKey([0x53; 32]),
        server_key: zeroize::Zeroizing::new([0x64; 32]),
        kdf_params: KdfParams {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
        tickets_invalid_before_ns: 0,
    };
    let make = |version| {
        ServerHandshake::new(
            ListenerPolicy::new(BindingMode::TlsExporter),
            TransportKind::Tcp,
            &secrets,
            AuthInitView {
                user: NormalizedUsername::from_raw("alice").unwrap(),
                client_nonce: [0x31; 32],
                binding_mode: BindingMode::TlsExporter,
                version,
            },
            [0x75; 32],
            KdfParams::DEFAULT,
            |_| Some(user.clone()),
        )
        .unwrap()
    };
    // Every handshake draws its own random server nonce: cut it out of the
    // transcript before comparing the two versions.
    let message = |version| {
        let handshake = make(version);
        let nonce = handshake.challenge().server_nonce;
        let mut bytes = handshake.auth_message_for_test().unwrap();
        let at = bytes
            .windows(nonce.len())
            .position(|window| window == &nonce[..])
            .expect("the transcript carries the server nonce");
        bytes.drain(at..at + nonce.len());
        bytes
    };
    let v1 = message(1);
    let v2 = message(2);
    assert_eq!(v1.len(), v2.len());
    assert_eq!(&v1[..v1.len() - 1], &v2[..v2.len() - 1]);
    assert_eq!(v1.last(), Some(&1));
    assert_eq!(v2.last(), Some(&2));
}
