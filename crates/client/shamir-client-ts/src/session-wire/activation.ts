/**
 * Session activation: challenge / confirm / grant frames, HKDF-SHA256 holder
 * key derivation, and the client confirmation flow.
 *
 * TS mirror of `crates/net/shamir-connect/src/common/model/session/activation.rs`,
 * `crates/net/shamir-connect/src/frames/activation.rs`, and
 * `hkdf_sha256` in `common/primitives/crypto.rs`.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import { type Platform } from '../core/support/platform.js';
import {
  Transcript,
  utf8,
  writeBindingProfile,
  SESSION_ACTIVATION_V1,
  SESSION_ACTIVATION_HOLDER_V1,
  type SessionBindingProfile,
  openFrame,
  finishFrame,
  readTag,
  readU64,
  readBinExact,
  encodeFrameFields,
} from './transcript.js';
import { type SessionGrant, writeSessionGrant, readSessionGrant } from './session.js';

/** Wire tags (frames/activation.rs). */
export const ACTIVATION_CHALLENGE_TAG = 0x20;
export const ACTIVATION_CONFIRM_TAG = 0x21;
export const ACTIVATION_GRANT_TAG = 0x22;

// ── frame types ──────────────────────────────────────────────────────────────

/** Server activation challenge payload. */
export interface ActivationChallenge {
  challenge: Uint8Array;
  expiresAtNs: bigint;
}

/** `[0x20, bin32 challenge, u64 expiresAtNs, bin32 sessionIdentity]`. */
export interface ActivationChallengeFrame {
  challenge: ActivationChallenge;
  sessionIdentity: Uint8Array;
}

/** `[0x21, bin32 challenge, bin32 mac]`. */
export interface ActivationConfirmFrame {
  challenge: Uint8Array;
  mac: Uint8Array;
}

/** `[0x22, session grant (8 fields)]` — 9-member array with tag. */
export interface ActivationGrantFrame {
  session: SessionGrant;
}

/** Encode the activation challenge frame. */
export function encodeActivationChallengeFrame(frame: ActivationChallengeFrame): Uint8Array {
  if (frame.challenge.challenge.length !== 32) {
    throw new RangeError('activation challenge must be 32 bytes');
  }
  if (frame.sessionIdentity.length !== 32) {
    throw new RangeError('session identity must be 32 bytes');
  }
  return encodeFrameFields(4, (w) => {
    w.writeUnsigned(ACTIVATION_CHALLENGE_TAG);
    w.writeBin(frame.challenge.challenge);
    w.writeUnsigned(frame.challenge.expiresAtNs);
    w.writeBin(frame.sessionIdentity);
  });
}

/** Strict decode of an activation challenge frame. */
export function decodeActivationChallengeFrame(bytes: Uint8Array): ActivationChallengeFrame {
  const context = 'activation challenge frame';
  const reader = openFrame(bytes, 4, context);
  readTag(reader, ACTIVATION_CHALLENGE_TAG, context);
  const challenge = readBinExact(reader, 32, context, 'challenge');
  const expiresAtNs = readU64(reader, context, 'expires_at_ns');
  const sessionIdentity = readBinExact(reader, 32, context, 'session_identity');
  finishFrame(reader, context);
  return { challenge: { challenge, expiresAtNs }, sessionIdentity };
}

/** Encode the activation confirm frame. */
export function encodeActivationConfirmFrame(frame: ActivationConfirmFrame): Uint8Array {
  if (frame.challenge.length !== 32) {
    throw new RangeError('activation challenge must be 32 bytes');
  }
  if (frame.mac.length !== 32) {
    throw new RangeError('activation mac must be 32 bytes');
  }
  return encodeFrameFields(3, (w) => {
    w.writeUnsigned(ACTIVATION_CONFIRM_TAG);
    w.writeBin(frame.challenge);
    w.writeBin(frame.mac);
  });
}

/** Strict decode of an activation confirm frame. */
export function decodeActivationConfirmFrame(bytes: Uint8Array): ActivationConfirmFrame {
  const context = 'activation confirm frame';
  const reader = openFrame(bytes, 3, context);
  readTag(reader, ACTIVATION_CONFIRM_TAG, context);
  const challenge = readBinExact(reader, 32, context, 'challenge');
  const mac = readBinExact(reader, 32, context, 'mac');
  finishFrame(reader, context);
  return { challenge, mac };
}

/** Encode the activation grant frame. */
export function encodeActivationGrantFrame(frame: ActivationGrantFrame): Uint8Array {
  return encodeFrameFields(9, (w) => {
    w.writeUnsigned(ACTIVATION_GRANT_TAG);
    writeSessionGrant(w, frame.session);
  });
}

/** Strict decode of an activation grant frame. */
export function decodeActivationGrantFrame(bytes: Uint8Array): ActivationGrantFrame {
  const context = 'activation grant frame';
  const reader = openFrame(bytes, 9, context);
  readTag(reader, ACTIVATION_GRANT_TAG, context);
  const session = readSessionGrant(reader, context);
  finishFrame(reader, context);
  return { session };
}

// ── HKDF-SHA256 (RFC 5869) ───────────────────────────────────────────────────

const HASH_LEN = 32;
/** Max expand output: 255 iterations of 32 bytes. */
const HKDF_MAX_LENGTH = 255 * HASH_LEN;

/**
 * RFC 5869 HKDF-SHA256, matching Rust `Hkdf::<Sha256>::new(Some(salt), ikm)`
 * `.expand(info, out)` byte-for-byte.
 */
export function hkdfSha256(
  platform: Platform,
  ikm: Uint8Array,
  salt: Uint8Array,
  info: Uint8Array,
  length = 32,
): Uint8Array {
  if (!Number.isInteger(length) || length < 1 || length > HKDF_MAX_LENGTH) {
    throw new RangeError(`hkdf length must be in 1..=${HKDF_MAX_LENGTH}`);
  }
  // Extract: PRK = HMAC(salt, ikm); empty salt means 32 zero bytes.
  const saltBytes = salt.length === 0 ? new Uint8Array(HASH_LEN) : salt;
  const prk = platform.hmacSha256(saltBytes, ikm);
  // Expand: T(i) = HMAC(PRK, T(i-1) || info || i).
  const blocks = Math.ceil(length / HASH_LEN);
  const okm = new Uint8Array(blocks * HASH_LEN);
  let prev: Uint8Array = new Uint8Array(0);
  for (let i = 1; i <= blocks; i++) {
    const input = new Uint8Array(prev.length + info.length + 1);
    input.set(prev, 0);
    input.set(info, prev.length);
    input[input.length - 1] = i;
    prev = platform.hmacSha256(prk, input);
    okm.set(prev, (i - 1) * HASH_LEN);
  }
  return okm.subarray(0, length);
}

function require32(bytes: Uint8Array, field: string): void {
  if (bytes.length !== 32) {
    throw new RangeError(`${field} must be 32 bytes`);
  }
}

// ── activation derivation / confirmation ─────────────────────────────────────

/**
 * Derive the activation holder key from the client key and transcript hash:
 * HKDF-SHA256(ikm=clientKey, salt=transcriptHash, info=SESSION_ACTIVATION_HOLDER_V1).
 */
export function deriveActivationHolderKey(
  platform: Platform,
  clientKey: Uint8Array,
  transcriptHash: Uint8Array,
): Uint8Array {
  require32(clientKey, 'client key');
  require32(transcriptHash, 'transcript hash');
  return hkdfSha256(platform, clientKey, transcriptHash, utf8(SESSION_ACTIVATION_HOLDER_V1), 32);
}

/**
 * Build the activation transcript:
 * `Transcript(SESSION_ACTIVATION_V1).bytes(challenge).bytes(sessionIdentity)
 * .bytes(utf8(audience)).optionalBytes(origin).writeBindingProfile(profile)`.
 */
export function buildActivationTranscript(
  challenge: Uint8Array,
  sessionIdentity: Uint8Array,
  audience: string,
  origin: string | undefined,
  profile: SessionBindingProfile,
): Uint8Array {
  require32(challenge, 'activation challenge');
  require32(sessionIdentity, 'session identity');
  const t = new Transcript(SESSION_ACTIVATION_V1)
    .bytes(challenge)
    .bytes(sessionIdentity)
    .bytes(utf8(audience))
    .optionalBytes(origin === undefined ? undefined : utf8(origin));
  writeBindingProfile(t, profile);
  return t.finish();
}

/** Build the activation MAC: HMAC-SHA256(holderKey, transcript). */
export function buildActivationMac(
  platform: Platform,
  holderKey: Uint8Array,
  transcript: Uint8Array,
): Uint8Array {
  require32(holderKey, 'holder key');
  const mac = platform.hmacSha256(holderKey, transcript);
  if (mac.length !== 32) {
    throw new RangeError('platform hmacSha256 must return 32 bytes');
  }
  return mac;
}

/** Holder key + MAC proving activation over the activation transcript. */
export interface ActivationConfirmation {
  holderKey: Uint8Array;
  mac: Uint8Array;
}

/**
 * Client confirmation of an activation challenge (mirrors Rust
 * `ActivationClient::confirm`, which performs no expiry check).
 */
export function confirmActivation(
  platform: Platform,
  clientKey: Uint8Array,
  authMessageBytes: Uint8Array,
  challenge: Uint8Array,
  sessionIdentity: Uint8Array,
  audience: string,
  origin: string | undefined,
  profile: SessionBindingProfile,
): ActivationConfirmation {
  require32(clientKey, 'client key');
  const transcriptHash = platform.sha256(authMessageBytes);
  const holderKey = deriveActivationHolderKey(platform, clientKey, transcriptHash);
  const transcript = buildActivationTranscript(
    challenge, sessionIdentity, audience, origin, profile,
  );
  const mac = buildActivationMac(platform, holderKey, transcript);
  // Return fresh copies so callers cannot mutate derived secret state.
  return { holderKey: new Uint8Array(holderKey), mac: new Uint8Array(mac) };
}
