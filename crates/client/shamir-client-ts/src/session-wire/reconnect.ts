/**
 * Session reconnect: request / challenge / proof / grant frames, challenge
 * transcript builders, client-side challenge verification, and holder proof
 * creation.
 *
 * TS mirror of `crates/net/shamir-connect/src/server/state/family/reconnect.rs`
 * (transcripts), `crates/net/shamir-connect/src/frames/reconnect.rs` (frames),
 * and the Rust client reconnect proof path.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import { type Platform } from '../core/support/platform.js';
import { ServerIdentityChangedError, SessionAuthError } from '../core/support/errors.js';
import {
  Transcript,
  utf8,
  writeBindingProfile,
  openFrame,
  finishFrame,
  readTag,
  readU8,
  readU64,
  readStr,
  readOptStr,
  readBin,
  readBinExact,
  encodeFrameFields,
} from './transcript.js';
import { type SessionGrant, writeSessionGrant, readSessionGrant } from './session.js';
import {
  type HolderProof,
  type HolderSigner,
  encodeHolderProof,
  decodeHolderProof,
  ed25519VerifyStrict,
} from './credential.js';
import { SessionHandle } from './proof.js';

// ── wire tags ────────────────────────────────────────────────────────────────

export const RECONNECT_REQUEST_TAG = 0x30;
export const RECONNECT_CHALLENGE_TAG = 0x31;
export const RECONNECT_PROOF_TAG = 0x32;
export const RECONNECT_GRANT_TAG = 0x33;

const ED25519_SIG_BYTES = 64;
const MAC_PROOF_BYTES = 32;
const LEN32 = 32;

// ── frame types ──────────────────────────────────────────────────────────────

/** Client reconnect request. */
export interface ReconnectRequest {
  handle: SessionHandle;
  clientNonce: Uint8Array;
  audience: string;
  origin?: string;
  listenerProfile: string;
  transportKind: number;
  bindingMode: number;
  tlsExporterOrZeros: Uint8Array;
  serverIdentityVersion: bigint;
}

/** Signed server reconnect challenge. */
export interface ReconnectChallenge {
  handleDigest: Uint8Array;
  generation: bigint;
  generationNonce: Uint8Array;
  clientNonce: Uint8Array;
  serverNonce: Uint8Array;
  newConnectionNonce: Uint8Array;
  audience: string;
  origin?: string;
  listenerProfile: string;
  transportKind: number;
  bindingMode: number;
  tlsExporterOrZeros: Uint8Array;
  serverIdentityKey: Uint8Array;
  serverIdentityVersion: bigint;
  expiresAtNs: bigint;
  challengeSig: Uint8Array;
}

/** `[0x32, bin(encodeHolderProof(proof))]`. */
export interface ReconnectProofFrame {
  proof: HolderProof;
}

/** `[0x33, session grant (8 fields)]`. */
export interface ReconnectGrantFrame {
  session: SessionGrant;
}

// ── frame encoding ───────────────────────────────────────────────────────────

function requireLen(bytes: Uint8Array, length: number, field: string): void {
  if (bytes.length !== length) {
    throw new RangeError(`${field} must be ${length} bytes`);
  }
}

function requireU64(value: bigint, field: string): void {
  if (value < 0n || value > 0xffff_ffff_ffff_ffffn) {
    throw new RangeError(`${field} out of unsigned 64-bit range`);
  }
}

/** Encode the reconnect request frame. */
export function encodeReconnectRequest(request: ReconnectRequest): Uint8Array {
  requireLen(request.clientNonce, LEN32, 'client nonce');
  requireLen(request.tlsExporterOrZeros, LEN32, 'tls exporter');
  requireU64(request.serverIdentityVersion, 'server_identity_version');
  return encodeFrameFields(10, (w) => {
    w.writeUnsigned(RECONNECT_REQUEST_TAG);
    w.writeBin(request.handle.bytes());
    w.writeBin(request.clientNonce);
    w.writeStr(request.audience);
    if (request.origin === undefined) w.writeNil();
    else w.writeStr(request.origin);
    w.writeStr(request.listenerProfile);
    w.writeUnsigned(request.transportKind);
    w.writeUnsigned(request.bindingMode);
    w.writeBin(request.tlsExporterOrZeros);
    w.writeUnsigned(request.serverIdentityVersion);
  });
}

/** Strict decode of the reconnect request frame. */
export function decodeReconnectRequest(bytes: Uint8Array): ReconnectRequest {
  const context = 'reconnect request frame';
  const reader = openFrame(bytes, 10, context);
  readTag(reader, RECONNECT_REQUEST_TAG, context);
  const handleBytes = readBinExact(reader, LEN32, context, 'handle');
  const clientNonce = readBinExact(reader, LEN32, context, 'client_nonce');
  const audience = readStr(reader, context, 'audience');
  const origin = readOptStr(reader, context, 'origin');
  const listenerProfile = readStr(reader, context, 'listener_profile');
  const transportKind = readU8(reader, context, 'transport_kind');
  const bindingMode = readU8(reader, context, 'binding_mode');
  const tlsExporterOrZeros = readBinExact(reader, LEN32, context, 'tls_exporter_or_zeros');
  const serverIdentityVersion = readU64(reader, context, 'server_identity_version');
  finishFrame(reader, context);
  return {
    handle: SessionHandle.fromBytes(handleBytes),
    clientNonce,
    audience,
    origin,
    listenerProfile,
    transportKind,
    bindingMode,
    tlsExporterOrZeros,
    serverIdentityVersion,
  };
}

/** Encode the reconnect challenge frame. */
export function encodeReconnectChallengeFrame(challenge: ReconnectChallenge): Uint8Array {
  requireLen(challenge.handleDigest, LEN32, 'handle digest');
  requireLen(challenge.generationNonce, LEN32, 'generation nonce');
  requireLen(challenge.clientNonce, LEN32, 'client nonce');
  requireLen(challenge.serverNonce, LEN32, 'server nonce');
  requireLen(challenge.newConnectionNonce, LEN32, 'new connection nonce');
  requireLen(challenge.tlsExporterOrZeros, LEN32, 'tls exporter');
  requireLen(challenge.serverIdentityKey, LEN32, 'server identity key');
  requireLen(challenge.challengeSig, ED25519_SIG_BYTES, 'challenge signature');
  requireU64(challenge.generation, 'generation');
  requireU64(challenge.serverIdentityVersion, 'server_identity_version');
  requireU64(challenge.expiresAtNs, 'expires_at_ns');
  return encodeFrameFields(17, (w) => {
    w.writeUnsigned(RECONNECT_CHALLENGE_TAG);
    w.writeBin(challenge.handleDigest);
    w.writeUnsigned(challenge.generation);
    w.writeBin(challenge.generationNonce);
    w.writeBin(challenge.clientNonce);
    w.writeBin(challenge.serverNonce);
    w.writeBin(challenge.newConnectionNonce);
    w.writeStr(challenge.audience);
    if (challenge.origin === undefined) w.writeNil();
    else w.writeStr(challenge.origin);
    w.writeStr(challenge.listenerProfile);
    w.writeUnsigned(challenge.transportKind);
    w.writeUnsigned(challenge.bindingMode);
    w.writeBin(challenge.tlsExporterOrZeros);
    w.writeBin(challenge.serverIdentityKey);
    w.writeUnsigned(challenge.serverIdentityVersion);
    w.writeUnsigned(challenge.expiresAtNs);
    w.writeBin(challenge.challengeSig);
  });
}

/** Strict decode of the reconnect challenge frame. */
export function decodeReconnectChallengeFrame(bytes: Uint8Array): ReconnectChallenge {
  const context = 'reconnect challenge frame';
  const reader = openFrame(bytes, 17, context);
  readTag(reader, RECONNECT_CHALLENGE_TAG, context);
  const handleDigest = readBinExact(reader, LEN32, context, 'handle_digest');
  const generation = readU64(reader, context, 'generation');
  const generationNonce = readBinExact(reader, LEN32, context, 'generation_nonce');
  const clientNonce = readBinExact(reader, LEN32, context, 'client_nonce');
  const serverNonce = readBinExact(reader, LEN32, context, 'server_nonce');
  const newConnectionNonce = readBinExact(reader, LEN32, context, 'new_connection_nonce');
  const audience = readStr(reader, context, 'audience');
  const origin = readOptStr(reader, context, 'origin');
  const listenerProfile = readStr(reader, context, 'listener_profile');
  const transportKind = readU8(reader, context, 'transport_kind');
  const bindingMode = readU8(reader, context, 'binding_mode');
  const tlsExporterOrZeros = readBinExact(reader, LEN32, context, 'tls_exporter_or_zeros');
  const serverIdentityKey = readBinExact(reader, LEN32, context, 'server_identity_key');
  const serverIdentityVersion = readU64(reader, context, 'server_identity_version');
  const expiresAtNs = readU64(reader, context, 'expires_at_ns');
  const challengeSig = readBinExact(reader, ED25519_SIG_BYTES, context, 'challenge_sig');
  finishFrame(reader, context);
  return {
    handleDigest, generation, generationNonce, clientNonce, serverNonce,
    newConnectionNonce, audience, origin, listenerProfile, transportKind,
    bindingMode, tlsExporterOrZeros, serverIdentityKey, serverIdentityVersion,
    expiresAtNs, challengeSig,
  };
}

/** Encode the reconnect proof frame. */
export function encodeReconnectProofFrame(frame: ReconnectProofFrame): Uint8Array {
  return encodeFrameFields(2, (w) => {
    w.writeUnsigned(RECONNECT_PROOF_TAG);
    w.writeBin(encodeHolderProof(frame.proof));
  });
}

/** Strict decode of the reconnect proof frame. */
export function decodeReconnectProofFrame(bytes: Uint8Array): ReconnectProofFrame {
  const context = 'reconnect proof frame';
  const reader = openFrame(bytes, 2, context);
  readTag(reader, RECONNECT_PROOF_TAG, context);
  const proofBytes = readBin(reader, context, 'proof');
  finishFrame(reader, context);
  return { proof: decodeHolderProofStrict(proofBytes, context) };
}

/** Encode the reconnect grant frame. */
export function encodeReconnectGrantFrame(frame: ReconnectGrantFrame): Uint8Array {
  return encodeFrameFields(9, (w) => {
    w.writeUnsigned(RECONNECT_GRANT_TAG);
    writeSessionGrant(w, frame.session);
  });
}

/** Strict decode of the reconnect grant frame. */
export function decodeReconnectGrantFrame(bytes: Uint8Array): ReconnectGrantFrame {
  const context = 'reconnect grant frame';
  const reader = openFrame(bytes, 9, context);
  readTag(reader, RECONNECT_GRANT_TAG, context);
  const session = readSessionGrant(reader, context);
  finishFrame(reader, context);
  return { session };
}

/** Strict holder-proof decode with a typed frame context. */
function decodeHolderProofStrict(bytes: Uint8Array, context: string): HolderProof {
  try {
    return decodeHolderProof(bytes);
  } catch {
    throw new SessionAuthError('invalid_frame', `${context}: invalid holder proof`);
  }
}

// ── transcripts ──────────────────────────────────────────────────────────────

/**
 * Build the reconnect challenge transcript (Rust
 * server/state/family/reconnect.rs field order).
 */
export function buildReconnectChallengeTranscript(challenge: ReconnectChallenge): Uint8Array {
  const t = new Transcript('SHAMIR-SESSION-RECONNECT-CHALLENGE-v1')
    .bytes(challenge.handleDigest)
    .u64(challenge.generation)
    .bytes(challenge.generationNonce)
    .bytes(challenge.clientNonce)
    .bytes(challenge.serverNonce)
    .bytes(challenge.newConnectionNonce)
    .bytes(utf8(challenge.audience))
    .optionalBytes(challenge.origin === undefined ? undefined : utf8(challenge.origin));
  writeBindingProfile(t, {
    listenerProfile: challenge.listenerProfile,
    transportKind: challenge.transportKind,
    bindingMode: challenge.bindingMode,
    tlsExporterOrZeros: challenge.tlsExporterOrZeros,
  });
  return t
    .bytes(challenge.serverIdentityKey)
    .u64(challenge.serverIdentityVersion)
    .u64(challenge.expiresAtNs)
    .finish();
}

/** Proof transcript over the hashed challenge transcript. */
export function buildReconnectProofTranscript(
  platform: Platform,
  challengeTranscript: Uint8Array,
): Uint8Array {
  return new Transcript('SHAMIR-SESSION-RECONNECT-PROOF-v1')
    .bytes(platform.sha256(challengeTranscript))
    .finish();
}

// ── verification ─────────────────────────────────────────────────────────────

/** Verify the challenge signature with strict Ed25519 over the challenge transcript. */
export function verifyReconnectChallengeSignature(
  platform: Platform,
  challenge: ReconnectChallenge,
): boolean {
  const transcript = buildReconnectChallengeTranscript(challenge);
  return ed25519VerifyStrict(challenge.challengeSig, transcript, challenge.serverIdentityKey);
}

/** Client-side reconnect verification policy. */
export interface ReconnectPolicy {
  trustedPin?: Uint8Array;
  expectedServerIdentityKey?: Uint8Array;
  expectedAudience?: string;
  expectedBindingMode?: number;
  expectedServerIdentityVersion?: bigint;
  nowNs?: bigint;
}

/**
 * Verify a reconnect challenge against the client policy. There is no rotation
 * chain in reconnect frames — any identity mismatch always rejects and the
 * caller must fall back to primary login.
 */
export function verifyReconnectChallenge(
  platform: Platform,
  challenge: ReconnectChallenge,
  policy: ReconnectPolicy = {},
): void {
  requireLen(challenge.handleDigest, LEN32, 'handle digest');
  requireLen(challenge.generationNonce, LEN32, 'generation nonce');
  requireLen(challenge.clientNonce, LEN32, 'client nonce');
  requireLen(challenge.serverNonce, LEN32, 'server nonce');
  requireLen(challenge.newConnectionNonce, LEN32, 'new connection nonce');
  requireLen(challenge.tlsExporterOrZeros, LEN32, 'tls exporter');
  requireLen(challenge.serverIdentityKey, LEN32, 'server identity key');
  requireLen(challenge.challengeSig, ED25519_SIG_BYTES, 'challenge signature');

  if (!verifyReconnectChallengeSignature(platform, challenge)) {
    throw new ServerIdentityChangedError('identity_sig_invalid', 'reconnect challenge signature invalid');
  }

  const nowNs = policy.nowNs ?? BigInt(Date.now()) * 1_000_000n;
  if (nowNs > challenge.expiresAtNs) {
    throw new SessionAuthError('challenge_expired', 'reconnect challenge expired');
  }

  if (policy.expectedServerIdentityKey !== undefined) {
    if (!platform.timingSafeEqual(challenge.serverIdentityKey, policy.expectedServerIdentityKey)) {
      throw new ServerIdentityChangedError('pin_mismatch', 'server identity key mismatch');
    }
  }
  if (policy.trustedPin !== undefined) {
    if (!platform.timingSafeEqual(platform.sha256(challenge.serverIdentityKey), policy.trustedPin)) {
      throw new ServerIdentityChangedError('pin_mismatch', 'server identity pin mismatch');
    }
  }

  if (policy.expectedAudience !== undefined && policy.expectedAudience !== challenge.audience) {
    throw new SessionAuthError('reconnect_rejected', 'reconnect audience mismatch');
  }
  if (policy.expectedBindingMode !== undefined && policy.expectedBindingMode !== challenge.bindingMode) {
    throw new SessionAuthError('reconnect_rejected', 'reconnect binding mode mismatch');
  }
  if (
    policy.expectedServerIdentityVersion !== undefined &&
    policy.expectedServerIdentityVersion !== challenge.serverIdentityVersion
  ) {
    throw new ServerIdentityChangedError('pin_mismatch', 'server identity version mismatch');
  }
}

// ── proof creation ───────────────────────────────────────────────────────────

/** Proof plus the transcripts it was computed over. */
export interface ReconnectProofResult {
  proof: HolderProof;
  challengeTranscript: Uint8Array;
  proofTranscript: Uint8Array;
}

/**
 * Build the challenge and proof transcripts and sign the proof with the
 * session holder signer. The caller MUST call `verifyReconnectChallenge`
 * BEFORE this function — it never verifies.
 */
export async function createReconnectProof(
  platform: Platform,
  challenge: ReconnectChallenge,
  holder: HolderSigner,
): Promise<ReconnectProofResult> {
  const challengeTranscript = buildReconnectChallengeTranscript(challenge);
  const proofTranscript = buildReconnectProofTranscript(platform, challengeTranscript);
  const proofBytes = await Promise.resolve(holder.prove(proofTranscript));
  const expected = holder.kind === 1 ? ED25519_SIG_BYTES : MAC_PROOF_BYTES;
  if (proofBytes.length !== expected) {
    throw new SessionAuthError('signing_failed', `holder proof must be ${expected} bytes`);
  }
  return {
    proof: { kind: holder.kind, bytes: proofBytes },
    challengeTranscript,
    proofTranscript,
  };
}
