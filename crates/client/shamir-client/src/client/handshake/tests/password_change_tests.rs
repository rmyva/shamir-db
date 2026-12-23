//! `change_password` against an emulated server: what is sent, what is refused
//! before anything is sent, and what the client reports afterwards.

use shamir_connect::common::changepw::{build_auth_message_cp, ChangePwAuthMessageInputs};
use shamir_connect::common::crypto::hmac_sha256;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{ActiveKeysChoice, DbRequest, DbResponse};
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use tokio::io::{duplex, DuplexStream};
use zeroize::Zeroizing;

use crate::client::{Client, LifecycleHooks, TestRequestFrame, TEST_INTERNAL_IDENTITY};
use crate::error::{ClientError, CloseCause};

const OLD: &[u8] = b"correct horse battery staple";
const NEW: &[u8] = b"donkey stapler paperclip";
const SALT: [u8; 16] = [5; 16];
const SERVER_NONCE: [u8; 32] = [0x34; 32];
const KDF: KdfParams = KdfParams {
    memory_kb: 19_456,
    time: 2,
    parallelism: 1,
    argon2_version: 0x13,
};

fn setup() -> (Client, DuplexStream, DuplexStream) {
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_client, s2c_server) = duplex(64 * 1024);
    let client = Client::for_test(s2c_client, c2s_client, LifecycleHooks::default());
    (client, c2s_server, s2c_server)
}

fn password(bytes: &[u8]) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(bytes.to_vec())
}

async fn next_request(server_in: &mut DuplexStream) -> (Option<u32>, DbRequest) {
    let bytes = read_frame(server_in, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("request frame");
    let frame = TestRequestFrame::from_msgpack(&bytes).expect("proof frame");
    assert!(frame.proof_valid());
    (
        frame.request_id,
        wire_decode(&frame.req).expect("request body"),
    )
}

async fn reply(server_out: &mut DuplexStream, rid: Option<u32>, response: &DbResponse) {
    let payload = wire_encode(response).expect("encode response");
    let bytes = ResponseEnvelope::ok(rid, payload)
        .to_msgpack()
        .expect("response envelope");
    write_frame(server_out, &bytes)
        .await
        .expect("write response");
}

#[tokio::test]
async fn sends_the_proof_and_the_choice_then_reports_the_ended_session() {
    let (mut client, mut server_in, mut server_out) = setup();
    client.set_account_for_test("alice");

    let server = async {
        let (rid, request) = next_request(&mut server_in).await;
        let DbRequest::ChangePasswordChallenge { client_nonce_cp } = request else {
            panic!("expected the challenge request");
        };
        let client_nonce_cp: [u8; 32] = client_nonce_cp.try_into().expect("32-byte nonce");
        reply(
            &mut server_out,
            rid,
            &DbResponse::ChangePasswordChallenge {
                server_nonce_cp: SERVER_NONCE.to_vec(),
                salt: SALT.to_vec(),
                kdf_memory_kb: KDF.memory_kb,
                kdf_time: KDF.time,
                kdf_parallelism: KDF.parallelism,
                kdf_argon2_version: KDF.argon2_version,
            },
        )
        .await;

        let (rid, request) = next_request(&mut server_in).await;
        let DbRequest::ChangePasswordVerify(secrets) = request else {
            panic!("expected the verify request");
        };
        assert_eq!(secrets.active_keys, ActiveKeysChoice::RevokeAll);

        // `for_test` is a plain-TCP session: no exporter.
        let auth_message = build_auth_message_cp(ChangePwAuthMessageInputs {
            username: &NormalizedUsername::from_raw("alice").expect("username"),
            session_id: &TEST_INTERNAL_IDENTITY,
            client_nonce_cp: &client_nonce_cp,
            server_nonce_cp: &SERVER_NONCE,
            salt: &SALT,
            kdf_params: KDF,
            transport_kind: TransportKind::Tcp,
            binding_mode: BindingMode::None,
            channel_binding_at_auth: &[0; 32],
        })
        .expect("auth message");
        let old = DerivedKeys::derive(OLD, &SALT, &KDF).expect("derive old");
        let signature = hmac_sha256(&old.stored_key.0, &auth_message);
        let proof: Vec<u8> = old
            .client_key
            .iter()
            .zip(signature)
            .map(|(key, signature)| key ^ signature)
            .collect();
        assert_eq!(secrets.client_proof_old, proof);

        let new = DerivedKeys::derive(NEW, &secrets.new_salt, &KDF).expect("derive new");
        assert_eq!(secrets.new_stored_key, new.stored_key.0.to_vec());
        assert_eq!(secrets.new_server_key, new.server_key.to_vec());

        reply(&mut server_out, rid, &DbResponse::ChangePasswordOk).await;
    };
    let change = client.change_password(password(OLD), password(NEW), ActiveKeysChoice::RevokeAll);
    let (changed, ()) = tokio::join!(change, server);
    changed.expect("password changed");

    assert!(matches!(
        client.ping().await,
        Err(ClientError::ConnectionClosed(
            CloseCause::PasswordChanged,
            _
        ))
    ));
}

#[tokio::test]
async fn weak_new_password_and_unknown_account_send_nothing() {
    let (mut client, mut server_in, _server_out) = setup();

    assert!(matches!(
        client
            .change_password(password(OLD), password(NEW), ActiveKeysChoice::KeepActive)
            .await,
        Err(ClientError::PrimaryLoginRequired)
    ));

    client.set_account_for_test("alice");
    assert!(matches!(
        client
            .change_password(
                password(OLD),
                password(b"short"),
                ActiveKeysChoice::KeepActive
            )
            .await,
        Err(ClientError::InvalidPassword(_))
    ));

    drop(client);
    assert!(
        read_frame(&mut server_in, MAX_FRAME_SIZE_DEFAULT)
            .await
            .is_err(),
        "no request may have been sent"
    );
}
