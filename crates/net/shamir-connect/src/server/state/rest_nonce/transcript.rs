//! Common transcript builder for REST request proofs.
//!
//! Layout (after the `SESSION_REST_REQUEST_V1` tag, all length-delimited
//! fields carry a `u32` big-endian length prefix):
//!
//! 1. `u8` proof version (`REST_REQUEST_PROOF_VERSION`)
//! 2. handle digest (32 bytes)
//! 3. `u64` big-endian generation
//! 4. generation nonce (32 bytes)
//! 5. request nonce (32 bytes)
//! 6. audience (length-delimited)
//! 7. authority (length-delimited)
//! 8. HTTP method (length-delimited)
//! 9. request path (length-delimited)
//! 10. content type (length-delimited)
//! 11. `u32` big-endian request id
//! 12. SHA-256 of the request body (32 bytes)

use crate::common::domain_tags::SESSION_REST_REQUEST_V1;
use crate::common::handle::HandleDigest;
use crate::common::transcript::Transcript;

use super::layout::REST_REQUEST_PROOF_VERSION;

/// Canonical fields of a REST request proof.
#[derive(Clone, PartialEq, Eq)]
pub struct RestRequestProofFields {
    /// Domain-separated digest of the session handle.
    pub handle_digest: HandleDigest,
    /// Live session generation.
    pub generation: u64,
    /// Nonce of the live session generation.
    pub generation_nonce: [u8; 32],
    /// One-use request nonce issued by the server.
    pub request_nonce: [u8; 32],
    /// REST session audience (`rest:<authority>`).
    pub audience: String,
    /// Canonical lowercase authority of the listener.
    pub authority: String,
    /// HTTP method.
    pub method: String,
    /// Request path.
    pub path: String,
    /// Request content type.
    pub content_type: String,
    /// Client request identifier.
    pub request_id: u32,
    /// SHA-256 of the request body.
    pub body_sha256: [u8; 32],
}

impl core::fmt::Debug for RestRequestProofFields {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestRequestProofFields")
            .field("handle_digest", &"<REDACTED>")
            .field("generation", &self.generation)
            .field("generation_nonce", &"<REDACTED>")
            .field("request_nonce", &"<REDACTED>")
            .field("audience", &self.audience)
            .field("authority", &self.authority)
            .field("method", &self.method)
            .field("path", &self.path)
            .field("content_type", &self.content_type)
            .field("request_id", &self.request_id)
            .field("body_sha256", &"<REDACTED>")
            .finish()
    }
}

/// Build the REST request proof transcript from `fields`.
pub fn build_rest_request_proof_transcript(fields: &RestRequestProofFields) -> Vec<u8> {
    let mut transcript = Transcript::new(SESSION_REST_REQUEST_V1);
    transcript
        .u8(REST_REQUEST_PROOF_VERSION)
        .bytes(fields.handle_digest.as_bytes())
        .u64(fields.generation)
        .bytes(&fields.generation_nonce)
        .bytes(&fields.request_nonce)
        .bytes(fields.audience.as_bytes())
        .bytes(fields.authority.as_bytes())
        .bytes(fields.method.as_bytes())
        .bytes(fields.path.as_bytes())
        .bytes(fields.content_type.as_bytes())
        .u32(fields.request_id)
        .bytes(&fields.body_sha256);
    transcript.finish()
}
