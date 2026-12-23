//! Proof-carrying request envelope types.
//!
//! A request frame binds the positional request envelope bytes to the
//! session handle digest, generation, connection nonce, generation nonce,
//! direction, sequence, and optional request id via a holder proof
//! (Ed25519 or HMAC).

use std::io::Write;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use zeroize::Zeroize;

use crate::common::credential::{HolderProof, HolderSigner, HolderVerifier};
use crate::common::crypto::sha256;
use crate::common::domain_tags::SESSION_REQUEST_V1;
use crate::common::error::{Error, Result};
use crate::common::handle::HandleDigest;
use crate::common::msgpack_extent;
use crate::common::msgpack_reader::MsgpackReader;
use crate::common::transcript::Transcript;

/// Role byte of a proof-carrying request frame (distinct from old roles).
pub const PROOF_ROLE_REQUEST: u8 = 4;

/// Direction bound into a request proof transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SessionDirection {
    /// Client → server request.
    ClientToServer = 0,
    /// Server → client message.
    ServerToClient = 1,
}

impl SessionDirection {
    /// Wire byte.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Positional request envelope authenticated by a holder proof.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthenticatedRequestEnvelope {
    /// Domain-separated digests of the session handle.
    pub handle_digest: HandleDigest,
    /// Session generation.
    pub generation: u64,
    /// Connection nonce.
    pub connection_nonce: [u8; 32],
    /// Generation nonce.
    pub generation_nonce: [u8; 32],
    /// Per-direction sequence number.
    pub sequence: u64,
    /// Optional request id.
    pub request_id: Option<u32>,
    /// Opaque request body bytes.
    pub body: Vec<u8>,
}

impl core::fmt::Debug for AuthenticatedRequestEnvelope {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AuthenticatedRequestEnvelope")
            .field("handle_digest", &"<REDACTED>")
            .field("generation", &self.generation)
            .field("connection_nonce", &"<REDACTED>")
            .field("generation_nonce", &"<REDACTED>")
            .field("sequence", &self.sequence)
            .field("request_id", &self.request_id)
            .field("body", &"<REDACTED>")
            .finish()
    }
}

impl AuthenticatedRequestEnvelope {
    /// Encode as the canonical 7-element positional MessagePack array:
    /// `[bin32(handle_digest), generation, bin32(connection_nonce),
    /// bin32(generation_nonce), sequence, nil|u32(request_id), bin(body)]`.
    pub fn to_msgpack(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        write_envelope(&mut out, &self.header(), &self.body)?;
        Ok(out)
    }

    /// Decode one strict canonical 7-element positional envelope.
    ///
    /// Rejects trailing bytes, malformed input, wrong field count or
    /// types, wrong binary lengths, and negative/out-of-range integers.
    pub fn from_msgpack(buf: &[u8]) -> Result<Self> {
        let (header, body) = decode_envelope(buf)?;
        Ok(Self::from_parts(header, body))
    }

    /// The fields preceding the body.
    pub fn header(&self) -> RequestHeader {
        RequestHeader {
            handle_digest: self.handle_digest,
            generation: self.generation,
            connection_nonce: self.connection_nonce,
            generation_nonce: self.generation_nonce,
            sequence: self.sequence,
            request_id: self.request_id,
        }
    }

    fn from_parts(header: RequestHeader, body: &[u8]) -> Self {
        Self {
            handle_digest: header.handle_digest,
            generation: header.generation,
            connection_nonce: header.connection_nonce,
            generation_nonce: header.generation_nonce,
            sequence: header.sequence,
            request_id: header.request_id,
            body: body.to_vec(),
        }
    }
}

/// The envelope fields preceding the body; all fixed-size.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RequestHeader {
    /// Domain-separated digests of the session handle.
    pub handle_digest: HandleDigest,
    /// Session generation.
    pub generation: u64,
    /// Connection nonce.
    pub connection_nonce: [u8; 32],
    /// Generation nonce.
    pub generation_nonce: [u8; 32],
    /// Per-direction sequence number.
    pub sequence: u64,
    /// Optional request id.
    pub request_id: Option<u32>,
}

impl core::fmt::Debug for RequestHeader {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RequestHeader")
            .field("generation", &self.generation)
            .field("sequence", &self.sequence)
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}

/// Write the canonical envelope encoding.
fn write_envelope<W: Write>(out: &mut W, header: &RequestHeader, body: &[u8]) -> Result<()> {
    rmp_serde::encode::write(
        out,
        &(
            serde_bytes::Bytes::new(header.handle_digest.as_bytes()),
            header.generation,
            serde_bytes::Bytes::new(&header.connection_nonce),
            serde_bytes::Bytes::new(&header.generation_nonce),
            header.sequence,
            header.request_id,
            serde_bytes::Bytes::new(body),
        ),
    )
    .map_err(|e| Error::Encoding(format!("proof envelope encode: {e}")))
}

/// Accepts only the bytes it already holds, in order: an encoding written
/// into it equals them exactly when every write succeeds and none are left.
struct Expected<'a>(&'a [u8]);

impl Write for Expected<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .strip_prefix(data)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Strict envelope decode borrowing the body from `buf`.
fn decode_envelope(buf: &[u8]) -> Result<(RequestHeader, &[u8])> {
    require_single_value("proof envelope decode", buf)?;
    let mut fields = MsgpackReader::new(buf);
    if fields.array_len() != Some(7) {
        return Err(Error::Encoding(
            "proof envelope decode: invalid array".to_owned(),
        ));
    }
    let handle_digest = HandleDigest::from_bytes(envelope_fixed_32(&mut fields, "handle_digest")?);
    let generation = envelope_u64(&mut fields, "generation")?;
    let connection_nonce = envelope_fixed_32(&mut fields, "connection_nonce")?;
    let generation_nonce = envelope_fixed_32(&mut fields, "generation_nonce")?;
    let sequence = envelope_u64(&mut fields, "sequence")?;
    let request_id = envelope_optional_u32(&mut fields, "request_id")?;
    let body = fields
        .bin()
        .ok_or_else(|| Error::Encoding("proof envelope decode: body must be bin".to_owned()))?;
    let header = RequestHeader {
        handle_digest,
        generation,
        connection_nonce,
        generation_nonce,
        sequence,
        request_id,
    };
    Ok((header, body))
}

/// Build the request proof transcript.
///
/// Layout: tag `SESSION_REQUEST_V1`, then
/// `bytes(handle_digest)`, `u64(generation)`, `bytes(connection_nonce)`,
/// `bytes(generation_nonce)`, `u8(direction)`, `u64(sequence)`,
/// `optional_u32(request_id)`, `bytes(sha256(authenticated_envelope_bytes))`.
pub fn build_request_proof_transcript(
    direction: SessionDirection,
    envelope: &AuthenticatedRequestEnvelope,
    authenticated_envelope_bytes: &[u8],
) -> Vec<u8> {
    request_transcript(direction, &envelope.header(), authenticated_envelope_bytes)
}

fn request_transcript(
    direction: SessionDirection,
    header: &RequestHeader,
    authenticated_envelope_bytes: &[u8],
) -> Vec<u8> {
    let envelope_hash = sha256(authenticated_envelope_bytes);
    let mut t = Transcript::new(SESSION_REQUEST_V1);
    t.bytes(header.handle_digest.as_bytes())
        .u64(header.generation)
        .bytes(&header.connection_nonce)
        .bytes(&header.generation_nonce)
        .u8(direction.as_u8())
        .u64(header.sequence)
        .optional_u32(header.request_id)
        .bytes(&envelope_hash);
    t.finish()
}

/// Proof-carrying request frame (envelope bytes plus holder proof).
#[derive(Clone)]
pub struct ProofRequestFrame {
    envelope: AuthenticatedRequestEnvelope,
    authenticated_bytes: Vec<u8>,
    proof: HolderProof,
}

impl Drop for ProofRequestFrame {
    /// A request body may carry credentials: wipe both copies of it.
    fn drop(&mut self) {
        self.envelope.body.zeroize();
        self.authenticated_bytes.zeroize();
    }
}

impl core::fmt::Debug for ProofRequestFrame {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ProofRequestFrame")
            .field("generation", &self.envelope.generation)
            .field("sequence", &self.envelope.sequence)
            .field("request_id", &self.envelope.request_id)
            .field("envelope", &"<REDACTED>")
            .field("authenticated_bytes", &"<REDACTED>")
            .field("proof", &"<REDACTED>")
            .finish()
    }
}

impl ProofRequestFrame {
    /// Encode the envelope, build the client→server transcript, and sign it.
    pub fn sign(envelope: AuthenticatedRequestEnvelope, signer: &HolderSigner) -> Result<Self> {
        let authenticated_bytes = envelope.to_msgpack()?;
        let transcript = build_request_proof_transcript(
            SessionDirection::ClientToServer,
            &envelope,
            &authenticated_bytes,
        );
        let proof = signer.prove(&transcript);
        Ok(Self {
            envelope,
            authenticated_bytes,
            proof,
        })
    }

    /// Build a frame from an envelope and an existing proof without signing.
    pub fn new(envelope: AuthenticatedRequestEnvelope, proof: HolderProof) -> Result<Self> {
        let authenticated_bytes = envelope.to_msgpack()?;
        Ok(Self {
            envelope,
            authenticated_bytes,
            proof,
        })
    }

    /// Authenticated envelope.
    pub fn envelope(&self) -> &AuthenticatedRequestEnvelope {
        &self.envelope
    }

    /// Holder proof carried by this frame.
    pub fn proof(&self) -> &HolderProof {
        &self.proof
    }

    /// Exact envelope bytes stored in this frame.
    pub fn authenticated_bytes(&self) -> &[u8] {
        &self.authenticated_bytes
    }

    /// Transcript for the given direction over the stored envelope bytes.
    pub fn proof_transcript(&self, direction: SessionDirection) -> Vec<u8> {
        build_request_proof_transcript(direction, &self.envelope, &self.authenticated_bytes)
    }

    /// Verify this frame's proof in the client→server direction.
    pub fn verify(&self, verifier: &HolderVerifier) -> bool {
        let transcript = self.proof_transcript(SessionDirection::ClientToServer);
        verifier.verify(&transcript, &self.proof)
    }

    /// Encode the atomic outer frame:
    /// `[PROOF_ROLE_REQUEST, bin(authenticated_bytes), bin(proof)]`.
    pub fn to_msgpack(&self) -> Result<Vec<u8>> {
        let proof_bytes = self.proof.encode();
        rmp_serde::to_vec(&(
            PROOF_ROLE_REQUEST,
            serde_bytes::Bytes::new(&self.authenticated_bytes),
            serde_bytes::Bytes::new(&proof_bytes),
        ))
        .map_err(|e| Error::Encoding(format!("proof frame encode: {e}")))
    }

    /// Decode and validate one strict proof-carrying request frame.
    ///
    /// Rejects legacy envelopes, trailing bytes, wrong roles, wrong array
    /// shapes, non-binary fields, invalid proofs, and non-canonical inner
    /// envelope bytes.
    pub fn from_msgpack(buf: &[u8]) -> Result<Self> {
        let view = ProofRequestView::from_msgpack(buf)?;
        Ok(Self {
            envelope: AuthenticatedRequestEnvelope::from_parts(view.header, view.body),
            authenticated_bytes: view.authenticated_bytes.to_vec(),
            proof: view.proof,
        })
    }
}

/// One decoded request frame borrowing the received bytes: nothing is copied
/// out of the frame before the caller has verified the proof.
pub struct ProofRequestView<'a> {
    header: RequestHeader,
    body: &'a [u8],
    body_range: Range<usize>,
    authenticated_bytes: &'a [u8],
    proof: HolderProof,
}

impl<'a> ProofRequestView<'a> {
    /// Decode with the strictness of [`ProofRequestFrame::from_msgpack`].
    pub fn from_msgpack(buf: &'a [u8]) -> Result<Self> {
        require_single_value("proof frame decode", buf)?;
        let mut fields = MsgpackReader::new(buf);
        if fields.array_len() != Some(3) {
            return Err(Error::Encoding(
                "proof frame decode: invalid array".to_owned(),
            ));
        }
        if fields.uint() != Some(u64::from(PROOF_ROLE_REQUEST)) {
            return Err(Error::Encoding("proof frame decode: wrong role".to_owned()));
        }
        let authenticated_bytes = fields.bin().ok_or_else(|| {
            Error::Encoding("proof frame decode: authenticated bytes must be bin".to_owned())
        })?;
        let proof_bytes = fields
            .bin()
            .ok_or_else(|| Error::Encoding("proof frame decode: proof must be bin".to_owned()))?;
        let proof = HolderProof::decode(proof_bytes)
            .map_err(|_| Error::Encoding("proof frame decode: invalid proof".to_owned()))?;
        let (header, body) = decode_envelope(authenticated_bytes)?;
        let mut expected = Expected(authenticated_bytes);
        if write_envelope(&mut expected, &header, body).is_err() || !expected.0.is_empty() {
            return Err(Error::Encoding(
                "proof frame decode: non-canonical envelope bytes".to_owned(),
            ));
        }
        // `body` is a sub-slice of `buf`.
        let start = body.as_ptr() as usize - buf.as_ptr() as usize;
        Ok(Self {
            header,
            body,
            body_range: start..start + body.len(),
            authenticated_bytes,
            proof,
        })
    }

    /// The envelope fields preceding the body.
    pub fn header(&self) -> &RequestHeader {
        &self.header
    }

    /// Request body bytes.
    pub fn body(&self) -> &'a [u8] {
        self.body
    }

    /// Where the body lies in the decoded frame, so the owner of the buffer
    /// can keep it without a second allocation.
    pub fn body_range(&self) -> Range<usize> {
        self.body_range.clone()
    }

    /// Verify the proof in the client→server direction.
    pub fn verify(&self, verifier: &HolderVerifier) -> bool {
        let transcript = request_transcript(
            SessionDirection::ClientToServer,
            &self.header,
            self.authenticated_bytes,
        );
        verifier.verify(&transcript, &self.proof)
    }
}

/// Monotonic per-direction sequence claimer.
pub struct SequenceClaimer {
    next: AtomicU64,
}

impl SequenceClaimer {
    /// Start at sequence 0.
    pub fn new() -> Self {
        Self {
            next: AtomicU64::new(0),
        }
    }

    /// Claim the next sequence, or `None` when only the wrap value remains.
    pub fn claim(&self) -> Option<u64> {
        self.next
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .ok()
    }

    /// Test-only constructor starting at an explicit sequence.
    #[cfg(test)]
    pub(crate) fn with_next(next: u64) -> Self {
        Self {
            next: AtomicU64::new(next),
        }
    }
}

impl Default for SequenceClaimer {
    fn default() -> Self {
        Self::new()
    }
}

/// Strict receiver-side sequence verifier bound to a connection nonce.
pub struct SequenceVerifier {
    connection_nonce: [u8; 32],
    next: Option<u64>,
}

impl SequenceVerifier {
    /// Start expecting sequence 0 for `connection_nonce`.
    pub fn new(connection_nonce: [u8; 32]) -> Self {
        Self {
            connection_nonce,
            next: Some(0),
        }
    }

    /// Connection nonce this verifier is bound to.
    pub fn connection_nonce(&self) -> &[u8; 32] {
        &self.connection_nonce
    }

    /// Next expected sequence, or `None` after wrap exhaustion.
    pub fn next_sequence(&self) -> Option<u64> {
        self.next
    }

    /// Accept `sequence` for this connection.
    ///
    /// Rejects a wrong connection nonce, a duplicate (`sequence < expected`),
    /// a gap (`sequence != expected`), and any sequence once the counter is
    /// exhausted at `u64` wrap, all with [`Error::AuthFailed`].
    pub fn accept(&mut self, connection_nonce: &[u8; 32], sequence: u64) -> Result<()> {
        if &self.connection_nonce != connection_nonce {
            return Err(Error::AuthFailed);
        }
        let Some(expected) = self.next else {
            return Err(Error::AuthFailed);
        };
        if sequence < expected {
            return Err(Error::AuthFailed);
        }
        if sequence != expected {
            return Err(Error::AuthFailed);
        }
        self.next = sequence.checked_add(1);
        Ok(())
    }

    /// Test-only constructor with an explicit expected sequence state.
    #[cfg(test)]
    pub(crate) fn with_next(connection_nonce: [u8; 32], next: Option<u64>) -> Self {
        Self {
            connection_nonce,
            next,
        }
    }
}

fn require_single_value(context: &str, buf: &[u8]) -> Result<()> {
    match msgpack_extent::scan(buf) {
        Some(len) if len == buf.len() => Ok(()),
        Some(_) => Err(Error::Encoding(format!(
            "{context}: trailing bytes after the value"
        ))),
        None => Err(Error::Encoding(format!(
            "{context}: malformed, truncated, oversized or over-deep msgpack"
        ))),
    }
}

fn envelope_fixed_32(fields: &mut MsgpackReader<'_>, field: &str) -> Result<[u8; 32]> {
    let bytes = fields
        .bin()
        .ok_or_else(|| Error::Encoding(format!("proof envelope decode: {field} must be bin")))?;
    bytes
        .try_into()
        .map_err(|_| Error::Encoding(format!("proof envelope decode: {field} must be 32 bytes")))
}

fn envelope_u64(fields: &mut MsgpackReader<'_>, field: &str) -> Result<u64> {
    fields
        .uint()
        .ok_or_else(|| Error::Encoding(format!("proof envelope decode: {field} must be u64")))
}

fn envelope_optional_u32(fields: &mut MsgpackReader<'_>, field: &str) -> Result<Option<u32>> {
    if fields.nil() {
        return Ok(None);
    }
    fields
        .uint()
        .and_then(|number| u32::try_from(number).ok())
        .map(Some)
        .ok_or_else(|| {
            Error::Encoding(format!("proof envelope decode: {field} must be nil or u32"))
        })
}
