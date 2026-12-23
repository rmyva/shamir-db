/**
 * Proof-carrying request envelopes, session handles, and sequence logic.
 *
 * TS mirror of `crates/net/shamir-connect/src/common/model/session/proof_envelope.rs`
 * and the wire/digest parts of `common/model/session/handle.rs`.
 *
 * A request frame binds the positional request envelope bytes to the session
 * handle digest, generation, connection nonce, generation nonce, direction,
 * sequence, and optional request id via a holder proof (Ed25519 or HMAC).
 * Secrets are redacted in `toString` / `toJSON` and never appear in errors.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import { WireWriter } from '../core/support/wire-dict/primitives/writer.js';
import { StrictReader } from '../core/support/wire-dict/primitives/reader.js';
import { WireStrictError } from '../core/support/wire-dict/primitives/errors.js';
import type { Platform } from '../core/support/platform.js';
import { SessionAuthError } from '../core/support/errors.js';
import {
  encodeHolderProof,
  decodeHolderProof,
  verifyHolderProof,
  type HolderProof,
  type HolderSigner,
  type HolderKind,
} from './credential.js';
import {
  Transcript,
  utf8,
  concatBytes,
  SESSION_HANDLE_DIGEST_V1,
  SESSION_REQUEST_V1,
  encodeFrameFields,
  openFrame,
  finishFrame,
  frameFail,
  readTag,
  readU64,
  readBin,
  readBinExact,
  writeRequestId,
  readOptionalU32,
} from './transcript.js';

// ── base64url (pure JS, RFC 4648 unpadded URL-safe) ─────────────────────────

const B64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';

/** Unpadded URL-safe base64 of `bytes`. */
export function base64UrlEncode(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; i += 3) {
    const b0 = bytes[i]!;
    const b1 = i + 1 < bytes.length ? bytes[i + 1]! : 0;
    const b2 = i + 2 < bytes.length ? bytes[i + 2]! : 0;
    out += B64_ALPHABET[b0 >> 2];
    out += B64_ALPHABET[((b0 & 0x03) << 4) | (b1 >> 4)];
    if (i + 1 < bytes.length) out += B64_ALPHABET[((b1 & 0x0f) << 2) | (b2 >> 6)];
    if (i + 2 < bytes.length) out += B64_ALPHABET[b2 & 0x3f];
  }
  return out;
}

/**
 * Strict unpadded URL-safe base64 decode: rejects `=`, whitespace, other
 * alphabets, impossible lengths (`% 4 === 1`), and non-canonical trailing
 * bits (detected by re-encoding and comparing).
 */
export function base64UrlDecode(input: string): Uint8Array {
  if (input.length % 4 === 1) {
    throw new WireStrictError('decode', 'base64url: impossible length');
  }
  const rev = new Map<string, number>();
  for (let i = 0; i < B64_ALPHABET.length; i++) rev.set(B64_ALPHABET[i]!, i);
  const out: number[] = [];
  let acc = 0;
  let bits = 0;
  for (let i = 0; i < input.length; i++) {
    const value = rev.get(input[i]!);
    if (value === undefined) {
      throw new WireStrictError('decode', 'base64url: invalid character');
    }
    acc = (acc << 6) | value;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out.push((acc >> bits) & 0xff);
    }
  }
  const bytes = new Uint8Array(out);
  if (base64UrlEncode(bytes) !== input) {
    throw new WireStrictError('decode', 'base64url: non-canonical trailing bits');
  }
  return bytes;
}

// ── session handle ───────────────────────────────────────────────────────────

/** Length of an opaque session handle in bytes. */
export const SESSION_HANDLE_BYTES = 32;

/** Wire-string prefix for an opaque session handle. */
export const HANDLE_WIRE_PREFIX = 'ss1.';

/** Opaque 32-byte session handle (bearer secret, redacted in debug output). */
export class SessionHandle {
  readonly #bytes: Uint8Array;

  private constructor(bytes: Uint8Array) {
    this.#bytes = bytes;
  }

  /** Wrap existing handle bytes (copied); requires exactly 32 bytes. */
  static fromBytes(bytes: Uint8Array): SessionHandle {
    if (bytes.length !== SESSION_HANDLE_BYTES) {
      throw new RangeError('session handle must be 32 bytes');
    }
    return new SessionHandle(new Uint8Array(bytes));
  }

  /** Parse the canonical `ss1.` wire string (strict, non-canonical rejected). */
  static parseWire(input: string): SessionHandle {
    if (!input.startsWith(HANDLE_WIRE_PREFIX)) {
      throw new WireStrictError('decode', 'session handle: missing ss1. prefix');
    }
    const encoded = input.slice(HANDLE_WIRE_PREFIX.length);
    const decoded = base64UrlDecode(encoded);
    if (decoded.length !== SESSION_HANDLE_BYTES) {
      throw new WireStrictError('decode', 'session handle: wrong length');
    }
    if (base64UrlEncode(decoded) !== encoded) {
      throw new WireStrictError('decode', 'session handle: non-canonical encoding');
    }
    return new SessionHandle(decoded);
  }

  /** Zero the handle bytes (logout). */
  destroy(): void {
    this.#bytes.fill(0);
  }

  /** A fresh copy of the raw handle bytes. */
  bytes(): Uint8Array {
    return new Uint8Array(this.#bytes);
  }

  /** Domain-separated digest: `SHA256(tag || handle_bytes)`. */
  digest(platform: Platform): Uint8Array {
    return platform.sha256(concatBytes([utf8(SESSION_HANDLE_DIGEST_V1), this.#bytes]));
  }

  /** Canonical wire string (`ss1.` + unpadded URL-safe base64). */
  toWireString(): string {
    return HANDLE_WIRE_PREFIX + base64UrlEncode(this.#bytes);
  }

  toString(): string {
    return 'SessionHandle(<REDACTED>)';
  }

  toJSON(): string {
    return '<REDACTED>';
  }
}

/** Domain-separated digest of raw handle bytes (requires 32 bytes). */
export function handleDigestForBytes(platform: Platform, handleBytes: Uint8Array): Uint8Array {
  if (handleBytes.length !== SESSION_HANDLE_BYTES) {
    throw new RangeError('session handle must be 32 bytes');
  }
  return platform.sha256(concatBytes([utf8(SESSION_HANDLE_DIGEST_V1), handleBytes]));
}

// ── authenticated request envelope ───────────────────────────────────────────

/** Positional request envelope authenticated by a holder proof. */
export interface AuthenticatedRequestEnvelope {
  readonly handleDigest: Uint8Array;
  readonly generation: bigint;
  readonly connectionNonce: Uint8Array;
  readonly generationNonce: Uint8Array;
  readonly sequence: bigint;
  readonly requestId?: number;
  readonly body: Uint8Array;
}

function require32(bytes: Uint8Array, field: string): void {
  if (bytes.length !== 32) {
    throw new RangeError(`${field} must be 32 bytes`);
  }
}

function requireU64(value: bigint, field: string): void {
  if (value < 0n || value > 0xffff_ffff_ffff_ffffn) {
    throw new RangeError(`${field} out of unsigned 64-bit range`);
  }
}

/**
 * Encode as the canonical 7-element positional MessagePack array:
 * `[bin32(handle_digest), generation, bin32(connection_nonce),
 * bin32(generation_nonce), sequence, nil|u32(request_id), bin(body)]`.
 */
export function encodeAuthenticatedRequestEnvelope(
  envelope: AuthenticatedRequestEnvelope,
): Uint8Array {
  require32(envelope.handleDigest, 'handle digest');
  require32(envelope.connectionNonce, 'connection nonce');
  require32(envelope.generationNonce, 'generation nonce');
  requireU64(envelope.generation, 'generation');
  requireU64(envelope.sequence, 'sequence');
  return encodeFrameFields(7, (w) => {
    w.writeBin(envelope.handleDigest);
    w.writeUnsigned(envelope.generation);
    w.writeBin(envelope.connectionNonce);
    w.writeBin(envelope.generationNonce);
    w.writeUnsigned(envelope.sequence);
    writeRequestId(w, envelope.requestId);
    w.writeBin(envelope.body);
  });
}

/** Decode one strict canonical 7-element positional envelope. */
export function decodeAuthenticatedRequestEnvelope(
  bytes: Uint8Array,
): AuthenticatedRequestEnvelope {
  const context = 'proof envelope decode';
  const reader = openFrame(bytes, 7, context);
  const handleDigest = readBinExact(reader, 32, context, 'handle_digest');
  const generation = readU64(reader, context, 'generation');
  const connectionNonce = readBinExact(reader, 32, context, 'connection_nonce');
  const generationNonce = readBinExact(reader, 32, context, 'generation_nonce');
  const sequence = readU64(reader, context, 'sequence');
  const requestId = readOptionalU32(reader, context, 'request_id');
  const body = readBin(reader, context, 'body');
  finishFrame(reader, context);
  return {
    handleDigest,
    generation,
    connectionNonce,
    generationNonce,
    sequence,
    requestId,
    body,
  };
}

// ── request proof transcript ─────────────────────────────────────────────────

/** Client → server request direction. */
export const SESSION_DIRECTION_CLIENT_TO_SERVER = 0;
/** Server → client message direction. */
export const SESSION_DIRECTION_SERVER_TO_CLIENT = 1;

/**
 * Build the request proof transcript: tag `SESSION_REQUEST_V1`, then
 * `bytes(handle_digest)`, `u64(generation)`, `bytes(connection_nonce)`,
 * `bytes(generation_nonce)`, `u8(direction)`, `u64(sequence)`,
 * `optional_u32(request_id)`, `bytes(sha256(authenticated_envelope_bytes))`.
 */
export function buildRequestProofTranscript(
  platform: Platform,
  direction: 0 | 1,
  envelope: AuthenticatedRequestEnvelope,
  authenticatedEnvelopeBytes: Uint8Array,
): Uint8Array {
  const envelopeHash = platform.sha256(authenticatedEnvelopeBytes);
  return new Transcript(SESSION_REQUEST_V1)
    .bytes(envelope.handleDigest)
    .u64(envelope.generation)
    .bytes(envelope.connectionNonce)
    .bytes(envelope.generationNonce)
    .u8(direction)
    .u64(envelope.sequence)
    .optionalU32(envelope.requestId)
    .bytes(envelopeHash)
    .finish();
}

// ── proof request frame ──────────────────────────────────────────────────────

/** Role byte of a proof-carrying request frame (distinct from old roles). */
export const PROOF_ROLE_REQUEST = 4;

/** Proof-carrying request frame (envelope bytes plus holder proof). */
export interface ProofRequestFrame {
  readonly envelope: AuthenticatedRequestEnvelope;
  readonly authenticatedBytes: Uint8Array;
  readonly proof: HolderProof;
}

/**
 * Encode the atomic outer frame:
 * `[PROOF_ROLE_REQUEST, bin(authenticated_bytes), bin(proof)]`.
 */
export function encodeProofRequestFrame(
  authenticatedBytes: Uint8Array,
  proof: HolderProof,
): Uint8Array {
  return encodeFrameFields(3, (w) => {
    w.writeUnsigned(PROOF_ROLE_REQUEST);
    w.writeBin(authenticatedBytes);
    w.writeBin(encodeHolderProof(proof));
  });
}

/** Decode and validate one strict proof-carrying request frame. */
export function decodeProofRequestFrame(bytes: Uint8Array): ProofRequestFrame {
  const context = 'proof frame decode';
  const reader = openFrame(bytes, 3, context);
  readTag(reader, PROOF_ROLE_REQUEST, context);
  const authenticatedBytes = readBin(reader, context, 'authenticated bytes');
  const proofBytes = readBin(reader, context, 'proof');
  finishFrame(reader, context);
  let proof: HolderProof;
  try {
    proof = decodeHolderProof(proofBytes);
  } catch (err) {
    if (err instanceof WireStrictError) frameFail(context, 'invalid proof');
    throw err;
  }
  let envelope: AuthenticatedRequestEnvelope;
  try {
    envelope = decodeAuthenticatedRequestEnvelope(authenticatedBytes);
  } catch (err) {
    if (err instanceof WireStrictError) frameFail(context, err.message);
    throw err;
  }
  const canonical = encodeAuthenticatedRequestEnvelope(envelope);
  if (!byteEquals(canonical, authenticatedBytes)) {
    frameFail(context, 'non-canonical envelope bytes');
  }
  return { envelope, authenticatedBytes, proof };
}

function byteEquals(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i]! ^ b[i]!;
  return diff === 0;
}

/**
 * Encode the envelope, build the client→server transcript, and sign it.
 * Works with synchronous or promise-returning signers.
 */
export async function signProofRequestFrame(
  platform: Platform,
  envelope: AuthenticatedRequestEnvelope,
  signer: HolderSigner,
): Promise<ProofRequestFrame> {
  const authenticatedBytes = encodeAuthenticatedRequestEnvelope(envelope);
  const transcript = buildRequestProofTranscript(
    platform,
    SESSION_DIRECTION_CLIENT_TO_SERVER,
    envelope,
    authenticatedBytes,
  );
  const proofBytes = await signer.prove(transcript);
  const expectedLength = signer.kind === 1 ? 64 : 32;
  if (proofBytes.length !== expectedLength) {
    throw new RangeError(`holder proof must be ${expectedLength} bytes`);
  }
  const proof: HolderProof = { kind: signer.kind as HolderKind, bytes: proofBytes };
  return { envelope, authenticatedBytes, proof };
}

// ── sequence bookkeeping ─────────────────────────────────────────────────────

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** Monotonic per-direction sequence claimer. */
export class SequenceClaimer {
  #next = 0n;

  /** Claim the next sequence; fails once only the wrap value remains. */
  claim(): bigint {
    if (this.#next > U64_MAX) {
      throw new SessionAuthError('sequence_exhausted', 'request sequence space exhausted');
    }
    const claimed = this.#next;
    this.#next += 1n;
    return claimed;
  }
}

/** Strict receiver-side sequence verifier bound to a connection nonce. */
export class SequenceVerifier {
  readonly #connectionNonce: Uint8Array;
  #next: bigint | undefined = 0n;

  constructor(connectionNonce: Uint8Array) {
    this.#connectionNonce = new Uint8Array(connectionNonce);
  }

  /** Accept `sequence` for this connection; rejects nonce/duplicate/gap/exhausted. */
  accept(connectionNonce: Uint8Array, sequence: bigint): void {
    if (!byteEquals(this.#connectionNonce, connectionNonce)) {
      throw new SessionAuthError('sequence_rejected', 'request sequence rejected');
    }
    const expected = this.#next;
    if (expected === undefined || sequence !== expected || sequence < 0n || sequence > U64_MAX) {
      throw new SessionAuthError('sequence_rejected', 'request sequence rejected');
    }
    this.#next = sequence + 1n > U64_MAX ? undefined : sequence + 1n;
  }
}

/** Verify a decoded frame's proof in the client→server direction. */
export function frameVerifyProof(
  platform: Platform,
  frame: ProofRequestFrame,
  verifier: { kind: 1; publicKey: Uint8Array } | { kind: 2; key: Uint8Array },
): boolean {
  const transcript = buildRequestProofTranscript(
    platform,
    SESSION_DIRECTION_CLIENT_TO_SERVER,
    frame.envelope,
    frame.authenticatedBytes,
  );
  if (verifier.kind === 1) {
    return verifyHolderProof(platform, 1, verifier.publicKey, transcript, frame.proof);
  }
  return verifyHolderProof(platform, 2, verifier.key, transcript, frame.proof);
}
