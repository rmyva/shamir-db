//! Card RV-CLIENT-35A189A9 regression tests for the typed encode helper
//! and the production roundtrip byte identity (card
//! RV-TRANSPORT-TCP-79910BA5).

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_query_types::wire::codec::wire_encode;
use shamir_transport_tcp::framing::write_frame;
use tokio::io::{duplex, AsyncReadExt, AsyncWrite};
use zeroize::Zeroizing;

use crate::client::encode_request_into;
use crate::client::{
    TEST_CONNECTION_NONCE, TEST_GENERATION, TEST_GENERATION_NONCE, TEST_HANDLE, TEST_HOLDER_KEY,
};
use crate::error::ClientError;
use crate::{Client, DbRequest, DbResponse};

/// `Serialize` impl whose serializer call always fails with a custom error —
/// the input for the typed-source regression test.
struct FailingSerialize;

impl serde::Serialize for FailingSerialize {
    fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("boom"))
    }
}

/// Card RV-CLIENT-35A189A9: an encoding failure of the typed request body
/// must surface as the source-bearing `ClientError::Encode` (wrapping the
/// typed `rmp_serde::encode::Error`), not as a stringly `ClientError::Protocol`
/// that erases the source chain (`source()` was `None`).
#[test]
fn rv_client_35a189a9_envelope_encode_error_keeps_typed_source() {
    let mut buf = Vec::new();
    let err = encode_request_into(&mut buf, &FailingSerialize).expect_err("serialize impl fails");
    assert!(matches!(err, ClientError::Encode(_)));
    assert!(
        std::error::Error::source(&err).is_some(),
        "Encode must carry the typed rmp_serde source"
    );
}

/// A valid framed Pong answer so the production roundtrip completes.
async fn answer_pong(writer: &mut (impl AsyncWrite + Unpin), rid: u32) {
    let payload = wire_encode(&DbResponse::Pong).expect("encode pong");
    let env = ResponseEnvelope::ok(Some(rid), payload);
    let bytes = env.to_msgpack().expect("encode response envelope");
    write_frame(writer, &bytes).await.expect("write_frame");
}

/// Wire-format identity exercised through PRODUCTION (card
/// RV-TRANSPORT-TCP-79910BA5): a real `Client::for_test` duplex roundtrip of
/// a `Ping`; the peer captures the RAW request frame — the 4-byte BE length
/// prefix `read_exact`-ed into a stack buffer, then the body — and
/// reassembles `prefix ++ body` (framing::read_frame strips the prefix, so it
/// must NOT be used here). It then answers with a valid framed Pong so the
/// roundtrip completes. The raw bytes must equal, byte for byte, the
/// independently signed/encoded `ProofRequestFrame` over
/// `AuthenticatedRequestEnvelope { handle_digest, generation, nonces,
/// sequence: 0, request_id: Some(7), req: wire_encode of DbRequest::Ping }`
/// → `to_msgpack()` prefixed with the same BE `u32`. This FAILS on any
/// wire-format regression of the proof-frame production path (the previous
/// test only reconstructed the encoding, never exercising production).
#[tokio::test(flavor = "current_thread")]
async fn rv_client_79910ba5_production_roundtrip_bytes_match_envelope_encoding() {
    let (client_write, mut server_read) = duplex(64 * 1024);
    let (client_read, mut server_write) = duplex(64 * 1024);
    let client = Client::for_test(
        client_read,
        client_write,
        crate::client::LifecycleHooks::default(),
    );
    client.set_next_request_id_for_test(7);

    let fut = client.ping();
    let peer = async {
        // RAW frame capture: the length prefix goes into a STACK buffer and
        // the payload into a Vec; reassemble prefix ++ body afterwards.
        let mut prefix = [0u8; 4];
        server_read
            .read_exact(&mut prefix)
            .await
            .expect("frame prefix");
        let len = u32::from_be_bytes(prefix) as usize;
        let mut body = vec![0u8; len];
        server_read.read_exact(&mut body).await.expect("frame body");
        let mut raw = prefix.to_vec();
        raw.extend_from_slice(&body);
        answer_pong(&mut server_write, 7).await;
        raw
    };
    let (res, raw) = tokio::join!(fut, peer);
    res.expect("ping roundtrip ok");

    let req = wire_encode(&DbRequest::Ping).expect("encode DbRequest::Ping");
    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: SessionHandle::from_bytes(TEST_HANDLE).digest(),
        generation: TEST_GENERATION,
        connection_nonce: TEST_CONNECTION_NONCE,
        generation_nonce: TEST_GENERATION_NONCE,
        sequence: 0,
        request_id: Some(7),
        body: req,
    };
    let signer = HolderSigner::Mac(Zeroizing::new(TEST_HOLDER_KEY));
    let frame = ProofRequestFrame::sign(envelope, &signer).expect("sign proof frame");
    let payload = frame.to_msgpack().expect("encode proof frame");
    let mut expected = (payload.len() as u32).to_be_bytes().to_vec();
    expected.extend_from_slice(&payload);

    assert_eq!(
        raw, expected,
        "wire bytes must match the proof frame encoding"
    );
}
