/**
 * Primary key login: hello / challenge / proofs / grant frames, transcripts,
 * challenge verification with pin + rotation handling, and proof signing.
 *
 * TS mirror of `crates/net/shamir-connect/src/common/model/session/key_login.rs`,
 * `crates/net/shamir-connect/src/frames/key_login.rs`,
 * `client/key_login.rs`, `client/rotation.rs`, and `build_rotation_proof_input`
 * in `common/runtime/rotation.rs`.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import { type Platform } from '../core/support/platform.js';
import { ServerIdentityChangedError, SessionAuthError } from '../core/support/errors.js';
import {
  Transcript,
  utf8,
  concatBytes,
  u64be,
  writeBindingProfile,
  type SessionBindingProfile,
  ROTATE_PROOF_V1,
  ROTATION_MAX_TRANSITION_NS,
  openFrame,
  finishFrame,
  readTag,
  readU8,
  readU64,
  readStr,
  readOptStr,
  readOptBin,
  readBin,
  readBinExact,
  encodeFrameFields,
} from './transcript.js';
import { type SessionGrant, writeSessionGrant, readSessionGrant } from './session.js';
import {
  type HolderProof,
  type Ed25519KeyHandle,
  ed25519VerifyStrict,
  encodeHolderProof,
  decodeHolderProof,
  CREDENTIAL_ALGORITHM_ED25519,
} from './credential.js';
import { WireWriter } from '../core/support/wire-dict/primitives/writer.js';

// ── wire tags ────────────────────────────────────────────────────────────────

export const KEY_LOGIN_HELLO_TAG = 0x10;
export const KEY_LOGIN_CHALLENGE_TAG = 0x11;
export const KEY_LOGIN_PROOFS_TAG = 0x12;
export const KEY_LOGIN_GRANT_TAG = 0x13;
export const KEY_LOGIN_CHALLENGE_ID_BYTES = 16;

const ED25519_SIG_BYTES = 64;
const KEY_BYTES = 32;
const NONCE_BYTES = 32;

// ── frame types ──────────────────────────────────────────────────────────────

/** Optional server-rotation chain attached to a key-login challenge. */
export interface ChallengeRotation {
  previousPub: Uint8Array;
  transitionUntilNs: bigint;
  rotationProof: Uint8Array;
}

/** Client hello (transcript input + wire frame). */
export interface KeyLoginHello {
  username: string;
  kid: string;
  algorithm: number;
  clientNonce: Uint8Array;
  audience: string;
  sessionSigningKey: Uint8Array;
}

/** Client-side context bound into the hello transcript. */
export interface KeyLoginContext {
  serverIdentityKey: Uint8Array;
  serverIdentityVersion: bigint;
  connectionNonce: Uint8Array;
  canonicalAuthority: string;
  origin?: string;
  binding: SessionBindingProfile;
}

/** Signed server challenge. */
export interface KeyLoginChallenge {
  serverNonce: Uint8Array;
  challengeId: Uint8Array;
  expiresAtNs: bigint;
  serverIdentityKey: Uint8Array;
  serverIdentityVersion: bigint;
  challengeRotation?: ChallengeRotation;
  challengeSig: Uint8Array;
}

/** `[0x11, connectionNonce bin32, challenge(8 fields)]`. */
export interface KeyLoginChallengeFrame {
  connectionNonce: Uint8Array;
  challenge: KeyLoginChallenge;
}

/** Client proofs proving credential + session key ownership. */
export interface KeyLoginClientProofs {
  credentialProof: Uint8Array;
  sessionKeyProof: HolderProof;
  serverIdentityKey: Uint8Array;
  challengeTranscriptHash: Uint8Array;
}

/** `[0x12, challengeId bin16, proofs(4 fields)]`. */
export interface KeyLoginProofsFrame {
  challengeId: Uint8Array;
  proofs: KeyLoginClientProofs;
}

/** Server grant, echoed transcript inputs and receipt signature. */
export interface KeyLoginGrant {
  username: string;
  kid: string;
  sessionSigningKey: Uint8Array;
  audience: string;
  serverIdentityKey: Uint8Array;
  serverIdentityVersion: bigint;
  challengeTranscriptHash: Uint8Array;
}

/** `[0x13, grant(7 fields), receiptSig bin64, session grant(8 fields)]`. */
export interface KeyLoginGrantFrame {
  grant: KeyLoginGrant;
  receiptSig: Uint8Array;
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

function writeRotation(w: WireWriter, rotation: ChallengeRotation): void {
  w.writeBin(rotation.previousPub);
  w.writeUnsigned(rotation.transitionUntilNs);
  w.writeBin(rotation.rotationProof);
}

/**
 * Encode the key-login hello frame. `authority` is the `host:port` (or IPC
 * endpoint) the client dialled and signs over.
 */
export function encodeKeyLoginHello(hello: KeyLoginHello, authority: string): Uint8Array {
  requireLen(hello.clientNonce, NONCE_BYTES, 'client nonce');
  requireLen(hello.sessionSigningKey, KEY_BYTES, 'session signing key');
  if (hello.algorithm !== CREDENTIAL_ALGORITHM_ED25519) {
    throw new RangeError(`unsupported credential algorithm: ${hello.algorithm}`);
  }
  return encodeFrameFields(8, (w) => {
    w.writeUnsigned(KEY_LOGIN_HELLO_TAG);
    w.writeStr(hello.username);
    w.writeStr(hello.kid);
    w.writeUnsigned(hello.algorithm);
    w.writeBin(hello.clientNonce);
    w.writeStr(hello.audience);
    w.writeBin(hello.sessionSigningKey);
    w.writeStr(authority);
  });
}

/** Strict decode of the key-login hello frame (only algorithm 1 accepted). */
export function decodeKeyLoginHello(bytes: Uint8Array): KeyLoginHello & { authority: string } {
  const context = 'key login hello frame';
  const reader = openFrame(bytes, 8, context);
  readTag(reader, KEY_LOGIN_HELLO_TAG, context);
  const username = readStr(reader, context, 'username');
  const kid = readStr(reader, context, 'kid');
  const algorithm = readU8(reader, context, 'algorithm');
  if (algorithm !== CREDENTIAL_ALGORITHM_ED25519) {
    throw new SessionAuthError('unsupported_algorithm', `credential algorithm ${algorithm} is not supported`);
  }
  const clientNonce = readBinExact(reader, NONCE_BYTES, context, 'client_nonce');
  const audience = readStr(reader, context, 'audience');
  const sessionSigningKey = readBinExact(reader, KEY_BYTES, context, 'session_signing_key');
  const authority = readStr(reader, context, 'authority');
  finishFrame(reader, context);
  return { username, kid, algorithm, clientNonce, audience, sessionSigningKey, authority };
}

/** Encode the key-login challenge frame. */
export function encodeKeyLoginChallengeFrame(frame: KeyLoginChallengeFrame): Uint8Array {
  const c = frame.challenge;
  requireLen(frame.connectionNonce, NONCE_BYTES, 'connection nonce');
  requireLen(c.serverNonce, NONCE_BYTES, 'server nonce');
  requireLen(c.challengeId, KEY_LOGIN_CHALLENGE_ID_BYTES, 'challenge id');
  requireLen(c.serverIdentityKey, KEY_BYTES, 'server identity key');
  requireLen(c.challengeSig, ED25519_SIG_BYTES, 'challenge signature');
  requireU64(c.expiresAtNs, 'expires_at_ns');
  requireU64(c.serverIdentityVersion, 'server_identity_version');
  return encodeFrameFields(9, (w) => {
    w.writeUnsigned(KEY_LOGIN_CHALLENGE_TAG);
    w.writeBin(frame.connectionNonce);
    w.writeBin(c.serverNonce);
    w.writeBin(c.challengeId);
    w.writeUnsigned(c.expiresAtNs);
    w.writeBin(c.serverIdentityKey);
    w.writeUnsigned(c.serverIdentityVersion);
    if (c.challengeRotation === undefined) {
      w.writeNil();
    } else {
      const inner = encodeFrameFields(3, (iw) => writeRotation(iw, c.challengeRotation!));
      w.writeBin(inner);
    }
    w.writeBin(c.challengeSig);
  });
}

/** Strict decode of the key-login challenge frame. */
export function decodeKeyLoginChallengeFrame(bytes: Uint8Array): KeyLoginChallengeFrame {
  const context = 'key login challenge frame';
  const reader = openFrame(bytes, 9, context);
  readTag(reader, KEY_LOGIN_CHALLENGE_TAG, context);
  const connectionNonce = readBinExact(reader, NONCE_BYTES, context, 'connection_nonce');
  const serverNonce = readBinExact(reader, NONCE_BYTES, context, 'server_nonce');
  const challengeId = readBinExact(reader, KEY_LOGIN_CHALLENGE_ID_BYTES, context, 'challenge_id');
  const expiresAtNs = readU64(reader, context, 'expires_at_ns');
  const serverIdentityKey = readBinExact(reader, KEY_BYTES, context, 'server_identity_key');
  const serverIdentityVersion = readU64(reader, context, 'server_identity_version');
  const rotationBytes = readOptBin(reader, context, 'challenge_rotation');
  const challengeRotation = rotationBytes === undefined
    ? undefined
    : readRotationInner(rotationBytes, context);
  const challengeSig = readBinExact(reader, ED25519_SIG_BYTES, context, 'challenge_sig');
  finishFrame(reader, context);
  return {
    connectionNonce,
    challenge: {
      serverNonce, challengeId, expiresAtNs, serverIdentityKey,
      serverIdentityVersion, challengeRotation, challengeSig,
    },
  };
}

/** Strict decode of the rotation chain `bin64(inner array3)`. */
function readRotationInner(bytes: Uint8Array, context: string): ChallengeRotation {
  const innerContext = 'key login challenge rotation';
  const reader = openFrame(bytes, 3, innerContext);
  const previousPub = readBinExact(reader, KEY_BYTES, innerContext, 'previous_pub');
  const transitionUntilNs = readU64(reader, innerContext, 'transition_until_ns');
  const rotationProof = readBinExact(reader, ED25519_SIG_BYTES, innerContext, 'rotation_proof');
  finishFrame(reader, innerContext);
  return { previousPub, transitionUntilNs, rotationProof };
}

/** Encode the key-login proofs frame. */
export function encodeKeyLoginProofsFrame(frame: KeyLoginProofsFrame): Uint8Array {
  requireLen(frame.challengeId, KEY_LOGIN_CHALLENGE_ID_BYTES, 'challenge id');
  requireLen(frame.proofs.credentialProof, ED25519_SIG_BYTES, 'credential proof');
  requireLen(frame.proofs.serverIdentityKey, KEY_BYTES, 'server identity key');
  requireLen(frame.proofs.challengeTranscriptHash, KEY_BYTES, 'challenge transcript hash');
  return encodeFrameFields(6, (w) => {
    w.writeUnsigned(KEY_LOGIN_PROOFS_TAG);
    w.writeBin(frame.challengeId);
    w.writeBin(frame.proofs.credentialProof);
    w.writeBin(encodeHolderProof(frame.proofs.sessionKeyProof));
    w.writeBin(frame.proofs.serverIdentityKey);
    w.writeBin(frame.proofs.challengeTranscriptHash);
  });
}

/** Strict holder-proof decode with a typed frame context. */
function decodeHolderProofStrict(bytes: Uint8Array, context: string): HolderProof {
  try {
    return decodeHolderProof(bytes);
  } catch {
    throw new SessionAuthError('invalid_frame', 'key login proofs frame: invalid session key proof');
  }
}

/** Strict decode of the key-login proofs frame. */
export function decodeKeyLoginProofsFrame(bytes: Uint8Array): KeyLoginProofsFrame {
  const context = 'key login proofs frame';
  const reader = openFrame(bytes, 6, context);
  readTag(reader, KEY_LOGIN_PROOFS_TAG, context);
  const challengeId = readBinExact(reader, KEY_LOGIN_CHALLENGE_ID_BYTES, context, 'challenge_id');
  const credentialProof = readBinExact(reader, ED25519_SIG_BYTES, context, 'credential_proof');
  const sessionKeyProof = decodeHolderProofStrict(
    readBin(reader, context, 'session_key_proof'),
    context,
  );
  const serverIdentityKey = readBinExact(reader, KEY_BYTES, context, 'server_identity_key');
  const challengeTranscriptHash = readBinExact(reader, KEY_BYTES, context, 'challenge_transcript_hash');
  finishFrame(reader, context);
  return { challengeId, proofs: { credentialProof, sessionKeyProof, serverIdentityKey, challengeTranscriptHash } };
}

/** Encode the key-login grant frame. */
export function encodeKeyLoginGrantFrame(frame: KeyLoginGrantFrame): Uint8Array {
  const g = frame.grant;
  requireLen(g.sessionSigningKey, KEY_BYTES, 'session signing key');
  requireLen(g.serverIdentityKey, KEY_BYTES, 'server identity key');
  requireLen(g.challengeTranscriptHash, KEY_BYTES, 'challenge transcript hash');
  requireLen(frame.receiptSig, ED25519_SIG_BYTES, 'receipt signature');
  requireU64(g.serverIdentityVersion, 'server_identity_version');
  return encodeFrameFields(17, (w) => {
    w.writeUnsigned(KEY_LOGIN_GRANT_TAG);
    w.writeStr(g.username);
    w.writeStr(g.kid);
    w.writeBin(g.sessionSigningKey);
    w.writeStr(g.audience);
    w.writeBin(g.serverIdentityKey);
    w.writeUnsigned(g.serverIdentityVersion);
    w.writeBin(g.challengeTranscriptHash);
    w.writeBin(frame.receiptSig);
    writeSessionGrant(w, frame.session);
  });
}

/** Strict decode of the key-login grant frame. */
export function decodeKeyLoginGrantFrame(bytes: Uint8Array): KeyLoginGrantFrame {
  const context = 'key login grant frame';
  const reader = openFrame(bytes, 17, context);
  readTag(reader, KEY_LOGIN_GRANT_TAG, context);
  const username = readStr(reader, context, 'username');
  const kid = readStr(reader, context, 'kid');
  const sessionSigningKey = readBinExact(reader, KEY_BYTES, context, 'session_signing_key');
  const audience = readStr(reader, context, 'audience');
  const serverIdentityKey = readBinExact(reader, KEY_BYTES, context, 'server_identity_key');
  const serverIdentityVersion = readU64(reader, context, 'server_identity_version');
  const challengeTranscriptHash = readBinExact(reader, KEY_BYTES, context, 'challenge_transcript_hash');
  const receiptSig = readBinExact(reader, ED25519_SIG_BYTES, context, 'receipt_sig');
  const session = readSessionGrant(reader, context);
  finishFrame(reader, context);
  return {
    grant: { username, kid, sessionSigningKey, audience, serverIdentityKey, serverIdentityVersion, challengeTranscriptHash },
    receiptSig,
    session,
  };
}

// ── transcripts ──────────────────────────────────────────────────────────────

/** Build the hello transcript (Rust key_login.rs field order). */
export function buildKeyLoginHelloTranscript(
  platform: Platform,
  hello: KeyLoginHello,
  context: KeyLoginContext,
): Uint8Array {
  requireLen(hello.clientNonce, NONCE_BYTES, 'client nonce');
  requireLen(hello.sessionSigningKey, KEY_BYTES, 'session signing key');
  requireLen(context.serverIdentityKey, KEY_BYTES, 'server identity key');
  requireLen(context.connectionNonce, NONCE_BYTES, 'connection nonce');
  const t = new Transcript('SHAMIR-KEY-LOGIN-HELLO-v1')
    .bytes(utf8(hello.username))
    .bytes(utf8(hello.kid))
    .u8(hello.algorithm)
    .bytes(hello.clientNonce)
    .bytes(utf8(hello.audience))
    .bytes(hello.sessionSigningKey)
    .bytes(context.serverIdentityKey)
    .u64(context.serverIdentityVersion)
    .bytes(context.connectionNonce)
    .bytes(utf8(context.canonicalAuthority))
    .optionalBytes(context.origin === undefined ? undefined : utf8(context.origin));
  writeBindingProfile(t, context.binding);
  return t.finish();
}

/** Challenge transcript over the hashed hello transcript. */
export function buildKeyLoginChallengeTranscript(
  platform: Platform,
  helloTranscript: Uint8Array,
  serverNonce: Uint8Array,
  challengeId: Uint8Array,
  expiresAtNs: bigint,
): Uint8Array {
  return new Transcript('SHAMIR-KEY-LOGIN-CHALLENGE-v1')
    .bytes(platform.sha256(helloTranscript))
    .bytes(serverNonce)
    .bytes(challengeId)
    .u64(expiresAtNs)
    .finish();
}

/** Credential-proof transcript over the hashed challenge transcript. */
export function buildKeyLoginCredentialProofTranscript(
  platform: Platform,
  challengeTranscript: Uint8Array,
): Uint8Array {
  return new Transcript('SHAMIR-KEY-LOGIN-CREDENTIAL-PROOF-v1')
    .bytes(platform.sha256(challengeTranscript))
    .finish();
}

/** Session-key-proof transcript over the hashed challenge transcript. */
export function buildKeyLoginSessionKeyTranscript(
  platform: Platform,
  challengeTranscript: Uint8Array,
): Uint8Array {
  return new Transcript('SHAMIR-KEY-LOGIN-SESSION-KEY-v1')
    .bytes(platform.sha256(challengeTranscript))
    .finish();
}

/** Receipt transcript bound to the granted session identity. */
export function buildKeyLoginReceiptTranscript(
  platform: Platform,
  challengeTranscriptHash: Uint8Array,
  handleBytes: Uint8Array,
  internalIdentity: Uint8Array,
  generation: bigint,
  generationNonce: Uint8Array,
): Uint8Array;
export function buildKeyLoginReceiptTranscript(
  platform: Platform,
  challengeTranscriptHash: Uint8Array,
  handle: { bytes(): Uint8Array },
  internalIdentity: Uint8Array,
  generation: bigint,
  generationNonce: Uint8Array,
): Uint8Array;
export function buildKeyLoginReceiptTranscript(
  _platform: Platform,
  challengeTranscriptHash: Uint8Array,
  handle: Uint8Array | { bytes(): Uint8Array },
  internalIdentity: Uint8Array,
  generation: bigint,
  generationNonce: Uint8Array,
): Uint8Array {
  requireLen(challengeTranscriptHash, KEY_BYTES, 'challenge transcript hash');
  requireLen(internalIdentity, KEY_BYTES, 'internal identity');
  requireLen(generationNonce, NONCE_BYTES, 'generation nonce');
  requireU64(generation, 'generation');
  const handleBytes = handle instanceof Uint8Array ? handle : handle.bytes();
  requireLen(handleBytes, NONCE_BYTES, 'session handle');
  return new Transcript('SHAMIR-KEY-LOGIN-RECEIPT-v1')
    .bytes(challengeTranscriptHash)
    .bytes(handleBytes)
    .bytes(internalIdentity)
    .u64(generation)
    .bytes(generationNonce)
    .finish();
}

/** `ROTATE_PROOF_V1 || sha256(previousPub) || currentPub || u64be(transitionUntilNs)`. */
export function buildRotationProofInput(
  platform: Platform,
  previousPub: Uint8Array,
  currentPub: Uint8Array,
  transitionUntilNs: bigint,
): Uint8Array {
  requireLen(previousPub, KEY_BYTES, 'previous pub key');
  requireLen(currentPub, KEY_BYTES, 'current pub key');
  requireU64(transitionUntilNs, 'transition_until_ns');
  return concatBytes([
    utf8(ROTATE_PROOF_V1),
    platform.sha256(previousPub),
    currentPub,
    u64be(transitionUntilNs),
  ]);
}

// ── challenge verification ───────────────────────────────────────────────────

/** Client-side key-login policy (authority, origin, binding, pin, time). */
export interface KeyLoginPolicy {
  canonicalAuthority: string;
  origin?: string;
  binding: SessionBindingProfile;
  trustedPin?: Uint8Array;
  nowNs?: bigint;
}

/** Verified challenge outputs consumed by the signing step. */
export interface VerifiedKeyLoginChallenge {
  serverIdentityKey: Uint8Array;
  serverIdentityVersion: bigint;
  connectionNonce: Uint8Array;
  helloTranscript: Uint8Array;
  challengeTranscript: Uint8Array;
  challengeTranscriptHash: Uint8Array;
  serverPin: Uint8Array;
}

/**
 * Verify a key-login challenge exactly as Rust `KeyLoginClient::verify_challenge`:
 * length validation, transcript construction, strict Ed25519 signature check,
 * expiry, then pin / rotation-chain verification. Verification happens before
 * any signing — this function never signs.
 */
export function verifyKeyLoginChallenge(
  platform: Platform,
  hello: KeyLoginHello,
  frame: KeyLoginChallengeFrame,
  policy: KeyLoginPolicy,
): VerifiedKeyLoginChallenge {
  const c = frame.challenge;
  // 1. Field lengths.
  requireLen(frame.connectionNonce, NONCE_BYTES, 'connection nonce');
  requireLen(c.serverNonce, NONCE_BYTES, 'server nonce');
  requireLen(c.challengeId, KEY_LOGIN_CHALLENGE_ID_BYTES, 'challenge id');
  requireLen(c.serverIdentityKey, KEY_BYTES, 'server identity key');
  requireLen(c.challengeSig, ED25519_SIG_BYTES, 'challenge signature');
  requireLen(hello.clientNonce, NONCE_BYTES, 'client nonce');
  requireLen(hello.sessionSigningKey, KEY_BYTES, 'session signing key');

  // 2. Build context and transcripts.
  const context: KeyLoginContext = {
    serverIdentityKey: c.serverIdentityKey,
    serverIdentityVersion: c.serverIdentityVersion,
    connectionNonce: frame.connectionNonce,
    canonicalAuthority: policy.canonicalAuthority,
    origin: policy.origin,
    binding: policy.binding,
  };
  const helloTranscript = buildKeyLoginHelloTranscript(platform, hello, context);
  const challengeTranscript = buildKeyLoginChallengeTranscript(
    platform, helloTranscript, c.serverNonce, c.challengeId, c.expiresAtNs,
  );

  // 3. Challenge signature over the challenge transcript.
  if (!ed25519VerifyStrict(c.challengeSig, challengeTranscript, c.serverIdentityKey)) {
    throw new ServerIdentityChangedError('identity_sig_invalid', 'key-login challenge signature invalid');
  }

  // 4. Expiry.
  const nowNs = policy.nowNs ?? BigInt(Date.now()) * 1_000_000n;
  if (nowNs > c.expiresAtNs) {
    throw new SessionAuthError('challenge_expired', 'key-login challenge expired');
  }

  // 5. Pin / rotation verification.
  const serverPin = platform.sha256(c.serverIdentityKey);
  if (policy.trustedPin !== undefined) {
    if (!platform.timingSafeEqual(policy.trustedPin, serverPin)) {
      // Pin differs: only a valid rotation chain may bridge the gap.
      const rotation = c.challengeRotation;
      if (rotation === undefined) {
        throw new ServerIdentityChangedError('pin_mismatch', 'server identity key does not match pin');
      }
      requireLen(rotation.previousPub, KEY_BYTES, 'previous pub key');
      requireLen(rotation.rotationProof, ED25519_SIG_BYTES, 'rotation proof');
      if (!platform.timingSafeEqual(platform.sha256(rotation.previousPub), policy.trustedPin)) {
        throw new ServerIdentityChangedError('pin_mismatch', 'previous identity key does not match pin');
      }
      const rotationInput = buildRotationProofInput(
        platform, rotation.previousPub, c.serverIdentityKey, rotation.transitionUntilNs,
      );
      if (!ed25519VerifyStrict(rotation.rotationProof, rotationInput, rotation.previousPub)) {
        throw new ServerIdentityChangedError('pin_mismatch', 'rotation proof invalid');
      }
      if (rotation.transitionUntilNs <= nowNs || rotation.transitionUntilNs > nowNs + ROTATION_MAX_TRANSITION_NS) {
        throw new ServerIdentityChangedError('pin_mismatch', 'rotation window invalid');
      }
    }
  }

  return {
    serverIdentityKey: c.serverIdentityKey,
    serverIdentityVersion: c.serverIdentityVersion,
    connectionNonce: frame.connectionNonce,
    helloTranscript,
    challengeTranscript,
    challengeTranscriptHash: platform.sha256(challengeTranscript),
    serverPin,
  };
}

// ── proof signing ────────────────────────────────────────────────────────────

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

/**
 * Sign the credential and session-key proofs over the verified challenge.
 * Call `verifyKeyLoginChallenge` first; this function never verifies.
 */
export async function signKeyLoginProofs(
  platform: Platform,
  verified: VerifiedKeyLoginChallenge,
  hello: KeyLoginHello,
  credentialKey: Ed25519KeyHandle,
  sessionKey: Ed25519KeyHandle,
): Promise<KeyLoginClientProofs> {
  void platform;
  if (!bytesEqual(sessionKey.publicKey, hello.sessionSigningKey)) {
    throw new SessionAuthError('session_key_mismatch', 'session signing key does not match the session key handle');
  }
  const credentialSig = await Promise.resolve(
    credentialKey.sign(buildKeyLoginCredentialProofTranscript(platform, verified.challengeTranscript)),
  );
  if (credentialSig.length !== ED25519_SIG_BYTES) {
    throw new SessionAuthError('signing_failed', 'credential signer returned a wrong-length signature');
  }
  const sessionSig = await Promise.resolve(
    sessionKey.sign(buildKeyLoginSessionKeyTranscript(platform, verified.challengeTranscript)),
  );
  if (sessionSig.length !== ED25519_SIG_BYTES) {
    throw new SessionAuthError('signing_failed', 'session key signer returned a wrong-length signature');
  }
  return {
    credentialProof: credentialSig,
    sessionKeyProof: { kind: 1, bytes: sessionSig },
    serverIdentityKey: verified.serverIdentityKey,
    challengeTranscriptHash: verified.challengeTranscriptHash,
  };
}

// ── grant verification ─────────────────────────────────────────────────────────

/**
 * Verify the grant echoes the hello / verified inputs, then verify the server
 * receipt signature over the receipt transcript. Returns the validated grant.
 */
export function verifyKeyLoginGrant(
  platform: Platform,
  input: {
    hello: KeyLoginHello;
    verified: VerifiedKeyLoginChallenge;
    grantFrame: KeyLoginGrantFrame;
  },
): KeyLoginGrant {
  const { hello, verified, grantFrame } = input;
  const g = grantFrame.grant;
  const check = (ok: boolean, detail: string): void => {
    if (!ok) throw new SessionAuthError('grant_mismatch', detail);
  };
  check(g.username === hello.username, 'grant username does not match');
  check(g.kid === hello.kid, 'grant kid does not match');
  check(g.audience === hello.audience, 'grant audience does not match');
  check(bytesEqual(g.sessionSigningKey, hello.sessionSigningKey), 'grant session signing key does not match');
  check(bytesEqual(g.serverIdentityKey, verified.serverIdentityKey), 'grant server identity key does not match');
  check(g.serverIdentityVersion === verified.serverIdentityVersion, 'grant server identity version does not match');
  check(bytesEqual(g.challengeTranscriptHash, verified.challengeTranscriptHash), 'grant challenge transcript hash does not match');

  const receiptTranscript = buildKeyLoginReceiptTranscript(
    platform,
    verified.challengeTranscriptHash,
    grantFrame.session.handle,
    grantFrame.session.internalIdentity,
    grantFrame.session.generation,
    grantFrame.session.generationNonce,
  );
  if (!ed25519VerifyStrict(grantFrame.receiptSig, receiptTranscript, g.serverIdentityKey)) {
    throw new ServerIdentityChangedError('identity_sig_invalid', 'key-login receipt signature invalid');
  }
  return g;
}
