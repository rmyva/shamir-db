/**
 * SCRAM-Argon2id crypto — PLATFORM-AGNOSTIC.
 *
 * Byte-for-byte mirror of the Rust reference implementation:
 *   - canonical `auth_message`  → crates/net/shamir-connect/src/common/auth_message.rs
 *   - SCRAM key schedule        → crates/net/shamir-connect/src/common/crypto.rs
 *
 * All crypto is delegated to the injected `Platform`; no `node:crypto` or
 * WebCrypto imports appear here.
 */

import type { Platform } from '../support/platform.js';
import { Point } from '@noble/ed25519';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { ChallengeLayoutError, QueryVersionIncompatibleError, ServerIdentityChangedError } from '../support/errors.js';

/** 14-byte ASCII header — must equal `AUTH_V1` in domain_tags.rs. */
const AUTH_V1 = new TextEncoder().encode('SHAMIR-AUTH-v1');

/** 15-byte ASCII header — must equal `CHGPW_V1` in domain_tags.rs. */
const CHGPW_V1 = new TextEncoder().encode('SHAMIR-CHGPW-v1');

/** Challenge-signature domain tag (design §3.1). */
const CHALLENGE_ID_V1 = new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1');


export const ARGON2_VERSION_13 = 0x13;
/** Transport tag for the TCP path (TransportKind::Tcp). */
export const TRANSPORT_KIND_TCP = 0x01;
/** Binding mode for the tls_exporter listener profile (BindingMode::TlsExporter). */
export const BINDING_MODE_TLS_EXPORTER = 0x01;
/** Transport tag for the WebSocket path (TransportKind::Ws). */
export const TRANSPORT_KIND_WS = 0x02;
/** Transport tag for the local-IPC path (TransportKind::Unix — spec
 * TRANSPORT_UNIX.md; one wire value covers both Unix domain socket and
 * Windows Named Pipe). */
export const TRANSPORT_KIND_UNIX = 0x03;
/** Transport tag for QUIC and WebTransport (TransportKind::Quic). */
export const TRANSPORT_KIND_QUIC = 0x04;
/** Binding mode for the browser path (BindingMode::TlsNoExport). */
export const BINDING_MODE_TLS_NO_EXPORT = 0x02;
/** Binding mode for local IPC — no TLS at all (BindingMode::None). Same
 * value the native `tcp+plain` profile uses; `tls_exporter_or_zeros` is
 * always 32 zero bytes for this mode. */
export const BINDING_MODE_NONE = 0x00;
/** Supported protocol version (ProtocolVersion::V2). */
export const SUPPORTED_VERSION = 0x02;

/**
 * Query-language wire version the client emits in every
 * `query_version`-carrying DbRequest envelope (`execute`, `tx_begin`,
 * `tx_execute`, `tx_commit`). MUST track `CURRENT_QUERY_LANG_VERSION` in
 * `crates/query/shamir-query-types/src/wire/db_message.rs` — v5 adds the field-ID /
 * scope request grammar; the server accepts no older version.
 */
export const CURRENT_QUERY_LANG_VERSION = 5;

/**
 * Pick the HIGHEST query-language major both sides support, mirroring the
 * Rust client (`client/handshake/version.rs`): this client supports exactly
 * `CURRENT_QUERY_LANG_VERSION`; a peer that announces no range (legacy scalar
 * or fully absent) is refused, as is any peer whose range misses it. Throws
 * {@link QueryVersionIncompatibleError} naming both ranges before the first
 * request.
 */
export function negotiateQueryVersion(serverMin: number | null, serverMax: number | null): number {
  const clientMin = CURRENT_QUERY_LANG_VERSION;
  const clientMax = CURRENT_QUERY_LANG_VERSION;
  if (serverMin === null || serverMax === null || serverMax === 0) {
    throw new QueryVersionIncompatibleError(clientMin, clientMax, serverMin, serverMax);
  }
  const lo = Math.max(clientMin, serverMin);
  const hi = Math.min(clientMax, serverMax);
  if (lo > hi) {
    throw new QueryVersionIncompatibleError(clientMin, clientMax, serverMin, serverMax);
  }
  return hi;
}

/** KDF parameters as carried in the server `challenge`. */
export interface KdfParams {
  memoryKb: number;
  time: number;
  parallelism: number;
  argon2Version: number;
}

export function validateKdfParams(kdf: KdfParams): void {
  if (
    !Number.isInteger(kdf.memoryKb) || kdf.memoryKb < 19456 || kdf.memoryKb > 262144 ||
    !Number.isInteger(kdf.time) || kdf.time < 2 || kdf.time > 8 ||
    !Number.isInteger(kdf.parallelism) || kdf.parallelism < 1 || kdf.parallelism > 8 ||
    !Number.isInteger(kdf.argon2Version) || kdf.argon2Version !== ARGON2_VERSION_13
  ) {
    throw new Error('kdf_params_rejected');
  }
}

/** Signed v2 challenge inputs. */
export interface ChallengeIdentityInputs {
  serverPubKey: Uint8Array;
  challengeSig: Uint8Array;
  clientNonce: Uint8Array;
  serverNonce: Uint8Array;
  salt: Uint8Array;
  kdf: KdfParams;
  transportKind: number;
  bindingMode: number;
  tlsExporterOrZeros: Uint8Array;
  trustedPin?: Uint8Array;
  rotation?: { previousPub: Uint8Array; transitionUntilNs: bigint; rotationProof: Uint8Array };
}

function challengeIdentityInput(platform: Platform, inputs: ChallengeIdentityInputs): Uint8Array {
  const u32 = (n: number): Uint8Array => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
  const parts = [CHALLENGE_ID_V1, platform.sha256(inputs.serverPubKey), inputs.clientNonce,
    inputs.serverNonce, inputs.salt, u32(inputs.kdf.memoryKb), u32(inputs.kdf.time),
    u32(inputs.kdf.parallelism), Uint8Array.of(inputs.kdf.argon2Version),
    Uint8Array.of(inputs.transportKind, inputs.bindingMode), inputs.tlsExporterOrZeros];
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let offset = 0;
  for (const part of parts) { out.set(part, offset); offset += part.length; }
  return out;
}

function verifyEd25519Strict(signature: Uint8Array, message: Uint8Array, publicKey: Uint8Array): boolean {
  // Noble 2.3.0 exports Point (also aliased as ExtendedPoint). fromHex(...,
  // false) enforces RFC8032 canonical point encodings; isSmallOrder rejects
  // the identity and other small-subgroup points, while isTorsionFree rejects
  // non-prime-subgroup points. This mirrors dalek's verify_strict: canonical
  // A/R, non-weak A, canonical S, exact equation.
  try {
    if (signature.length !== 64 || publicKey.length !== 32) return false;
    const a = Point.fromHex(publicKey, false);
    const rBytes = signature.subarray(0, 32);
    const r = Point.fromHex(rBytes, false);
    if (a.isSmallOrder() || r.isSmallOrder() || !a.isTorsionFree() || !r.isTorsionFree()) return false;
    let s = 0n;
    for (let i = 31; i >= 0; i--) s = (s << 8n) | BigInt(signature[32 + i]!);
    const order = ed.CURVE.n;
    if (s >= order) return false;
    const digest = sha512(ed.etc.concatBytes(rBytes, publicKey, message));
    let k = 0n;
    for (let i = 63; i >= 0; i--) k = (k << 8n) | BigInt(digest[i]!);
    k %= order;
    const multiply = (p: Point, n: bigint): Point => n === 0n ? Point.ZERO : p.multiply(n, false);
    return multiply(Point.BASE, s).equals(r.add(multiply(a, k)));
  } catch { return false; }
}

/** Verify v2 challenge signature and direct pin before password-derived work. */
export function verifyChallengeIdentity(platform: Platform, inputs: ChallengeIdentityInputs): void {
  if (inputs.serverPubKey.length !== 32 || inputs.challengeSig.length !== 64 ||
      inputs.clientNonce.length !== 32 || inputs.serverNonce.length !== 32 ||
      inputs.salt.length !== 16 || inputs.tlsExporterOrZeros.length !== 32) {
    throw new ChallengeLayoutError('challenge identity field length invalid');
  }
  const receivedPin = platform.sha256(inputs.serverPubKey);
  if (inputs.trustedPin !== undefined && inputs.trustedPin.length !== 32) throw new ServerIdentityChangedError('pin_mismatch', 'pin must be 32 bytes');
  if (inputs.challengeSig.length !== 64) throw new ServerIdentityChangedError('identity_sig_invalid');
  if (ed.etc.sha512Sync === undefined) ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));
  let challengeValid = false;
  try { challengeValid = verifyEd25519Strict(inputs.challengeSig, challengeIdentityInput(platform, inputs), inputs.serverPubKey); } catch { challengeValid = false; }
  if (!challengeValid) throw new ServerIdentityChangedError('identity_sig_invalid');
  const trustedPin = inputs.trustedPin;
  const pinnedMatches = trustedPin !== undefined && platform.timingSafeEqual(receivedPin, trustedPin);
  if (trustedPin === undefined || pinnedMatches) return;
  const chain = inputs.rotation;
  if (chain === undefined) throw new ServerIdentityChangedError('pin_mismatch');
  if (chain.previousPub.length !== 32 || chain.rotationProof.length !== 64) {
    throw new ServerIdentityChangedError('pin_mismatch', 'invalid rotation chain lengths');
  }
  if (!platform.timingSafeEqual(platform.sha256(chain.previousPub), trustedPin)) {
    throw new ServerIdentityChangedError('pin_mismatch', 'rotation anchor does not match configured pin');
  }
  const rotationInput = concat([
    new TextEncoder().encode('SHAMIR-ROTATE-PROOF-v1'),
    platform.sha256(chain.previousPub), inputs.serverPubKey, u64beChallenge(chain.transitionUntilNs),
  ]);
  let rotationValid = false;
  try { rotationValid = verifyEd25519Strict(chain.rotationProof, rotationInput, chain.previousPub); } catch { rotationValid = false; }
  const nowNs = BigInt(Date.now()) * 1_000_000n;
  const maxWindow = (7n * 24n * 60n * 60n + 60n * 60n) * 1_000_000_000n;
  if (!rotationValid || chain.transitionUntilNs <= nowNs || chain.transitionUntilNs > nowNs + maxWindow) {
    throw new ServerIdentityChangedError('pin_mismatch', 'invalid rotation chain');
  }
}

function u64beChallenge(value: bigint): Uint8Array {
  if (value < 0n || value > 0xffff_ffff_ffff_ffffn) throw new ServerIdentityChangedError('pin_mismatch', 'invalid rotation deadline');
  const out = new Uint8Array(8);
  for (let i = 7; i >= 0; i--) { out[i] = Number(value & 0xffn); value >>= 8n; }
  return out;
}


/** Inputs needed to rebuild the canonical `auth_message`. */
export interface AuthMessageChallenge {
  serverNonce: Uint8Array;
  salt: Uint8Array;
  kdf: KdfParams;
  /** 32-byte TLS exporter, or 32 zero bytes for the browser path. */
  tlsExporterOrZeros?: Uint8Array;
  transportKind?: number;
  bindingMode?: number;
  supportedVersion?: number;
}

function u16be(n: number): Uint8Array {
  const b = new Uint8Array(2);
  b[0] = (n >>> 8) & 0xff;
  b[1] = n & 0xff;
  return b;
}

function u32be(n: number): Uint8Array {
  const b = new Uint8Array(4);
  b[0] = (n >>> 24) & 0xff;
  b[1] = (n >>> 16) & 0xff;
  b[2] = (n >>> 8) & 0xff;
  b[3] = n & 0xff;
  return b;
}

function concat(parts: Uint8Array[]): Uint8Array {
  let len = 0;
  for (const p of parts) len += p.length;
  const out = new Uint8Array(len);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

function xor(a: Uint8Array, b: Uint8Array): Uint8Array {
  if (a.length !== b.length) throw new Error('xor length mismatch');
  const out = new Uint8Array(a.length);
  for (let i = 0; i < a.length; i++) out[i] = a[i] ^ b[i];
  return out;
}

/**
 * The server's form of an account name (RFC 8265 UsernameCaseMapped):
 * full-width and half-width forms mapped, lower-cased per code point (no
 * context rules: a final Σ stays σ), then NFC. Signed names take this form.
 */
export function normalizeUsername(username: string): string {
  const width = username.replace(/[\u3000\uff01-\uffee]/g, (c) => c.normalize('NFKC'));
  return Array.from(width, (c) => c.toLowerCase()).join('').normalize('NFC');
}

/**
 * Build the canonical `auth_message` byte string (spec §4.1).
 *
 * Layout (mirrors auth_message.rs::build):
 *   "SHAMIR-AUTH-v1"                       (14 bytes)
 *   u16_be(byte_len(username_nfc)) || username_nfc
 *   client_nonce(32) || server_nonce(32) || salt(16)
 *   u32_be(memory_kb) || u32_be(time) || u32_be(parallelism)
 *   u8(argon2_version) || u8(transport_kind) || u8(binding_mode)
 *   tls_exporter_or_zeros(32) || u8(supported_version)
 *
 * No platform dependency — pure byte arithmetic.
 */
export function buildAuthMessage(
  username: string,
  clientNonce: Uint8Array,
  challenge: AuthMessageChallenge,
): Uint8Array {
  const userBytes = new TextEncoder().encode(username);
  if (userBytes.length > 255) {
    throw new Error('username > 255 bytes after UTF-8 encoding');
  }
  if (clientNonce.length !== 32) {
    throw new Error(`client_nonce must be 32 bytes, got ${clientNonce.length}`);
  }
  if (challenge.serverNonce.length !== 32) {
    throw new Error(
      `server_nonce must be 32 bytes, got ${challenge.serverNonce.length}`,
    );
  }
  if (challenge.salt.length !== 16) {
    throw new Error(`salt must be 16 bytes, got ${challenge.salt.length}`);
  }
  const exporter = challenge.tlsExporterOrZeros ?? new Uint8Array(32);
  if (exporter.length !== 32) {
    throw new Error('tls_exporter_or_zeros must be 32 bytes');
  }

  return concat([
    AUTH_V1,
    u16be(userBytes.length),
    userBytes,
    clientNonce,
    challenge.serverNonce,
    challenge.salt,
    u32be(challenge.kdf.memoryKb),
    u32be(challenge.kdf.time),
    u32be(challenge.kdf.parallelism),
    Uint8Array.of(challenge.kdf.argon2Version & 0xff),
    Uint8Array.of((challenge.transportKind ?? TRANSPORT_KIND_WS) & 0xff),
    Uint8Array.of((challenge.bindingMode ?? BINDING_MODE_TLS_NO_EXPORT) & 0xff),
    exporter,
    Uint8Array.of((challenge.supportedVersion ?? SUPPORTED_VERSION) & 0xff),
  ]);
}

/**
 * Inputs needed to build the changePassword `auth_message_cp` (spec §12.5).
 * Mirrors `ChangePwAuthMessageInputs` in changepw.rs.
 */
export interface CpAuthMessageInputs {
  /** Already-normalized (NFC) username. */
  username: string;
  /** Active 32-byte session id. */
  sessionId: Uint8Array;
  /** Client-supplied per-request 32-byte CSPRNG nonce. */
  clientNonceCp: Uint8Array;
  /** Server-issued per-request 32-byte CSPRNG nonce. */
  serverNonceCp: Uint8Array;
  /** User's current 16-byte Argon2id salt. */
  salt: Uint8Array;
  /** User's current KDF parameters. */
  kdf: KdfParams;
  /** Transport tag snapshotted at session creation. */
  transportKind: number;
  /** Binding mode snapshotted at session creation. */
  bindingMode: number;
  /** 32-byte `channel_binding_at_auth` from the active session (zeros for WS path). */
  channelBindingAtAuth: Uint8Array;
}

/**
 * Build the canonical `auth_message_cp` byte string for the changePassword
 * flow (spec §12.5). Mirrors changepw.rs::build_auth_message_cp — different
 * domain tag and inputs from login's `buildAuthMessage` (notably includes
 * the live `session_id` and omits `supported_version`).
 *
 * Layout (mirrors changepw.rs::build_auth_message_cp):
 *   "SHAMIR-CHGPW-v1"                        (15 bytes)
 *   u16_be(byte_len(username_nfc)) || username_nfc
 *   session_id(32) || client_nonce_cp(32) || server_nonce_cp(32) || salt(16)
 *   u32_be(memory_kb) || u32_be(time) || u32_be(parallelism)
 *   u8(argon2_version) || u8(transport_kind) || u8(binding_mode)
 *   channel_binding_at_auth(32)
 *
 * No platform dependency — pure byte arithmetic.
 */
export function buildAuthMessageCp(inputs: CpAuthMessageInputs): Uint8Array {
  const userBytes = new TextEncoder().encode(inputs.username);
  if (userBytes.length > 255) {
    throw new Error('username > 255 bytes after UTF-8 encoding');
  }
  if (inputs.sessionId.length !== 32) {
    throw new Error(
      `session_id must be 32 bytes, got ${inputs.sessionId.length}`,
    );
  }
  if (inputs.clientNonceCp.length !== 32) {
    throw new Error(
      `client_nonce_cp must be 32 bytes, got ${inputs.clientNonceCp.length}`,
    );
  }
  if (inputs.serverNonceCp.length !== 32) {
    throw new Error(
      `server_nonce_cp must be 32 bytes, got ${inputs.serverNonceCp.length}`,
    );
  }
  if (inputs.salt.length !== 16) {
    throw new Error(`salt must be 16 bytes, got ${inputs.salt.length}`);
  }
  if (inputs.channelBindingAtAuth.length !== 32) {
    throw new Error(
      `channel_binding_at_auth must be 32 bytes, got ${inputs.channelBindingAtAuth.length}`,
    );
  }

  return concat([
    CHGPW_V1,
    u16be(userBytes.length),
    userBytes,
    inputs.sessionId,
    inputs.clientNonceCp,
    inputs.serverNonceCp,
    inputs.salt,
    u32be(inputs.kdf.memoryKb),
    u32be(inputs.kdf.time),
    u32be(inputs.kdf.parallelism),
    Uint8Array.of(inputs.kdf.argon2Version & 0xff),
    Uint8Array.of(inputs.transportKind & 0xff),
    Uint8Array.of(inputs.bindingMode & 0xff),
    inputs.channelBindingAtAuth,
  ]);
}

/** Result of `computeClientProof`. */
export interface ClientProofResult {
  clientProof: Uint8Array;
  serverKey: Uint8Array;
  /** SCRAM `stored_key` = SHA256(client_key) — useful for invariant tests. */
  storedKey: Uint8Array;
  /** Raw `client_key` — useful for invariant tests. */
  clientKey: Uint8Array;
}

/**
 * Derive the SCRAM proof + server key (spec §5.1.3 / crypto.rs):
 *   salted_password  = argon2id(password, salt, kdf)
 *   client_key       = HMAC-SHA256(salted_password, "Client Key")
 *   server_key       = HMAC-SHA256(salted_password, "Server Key")
 *   stored_key       = SHA256(client_key)
 *   client_signature = HMAC-SHA256(stored_key, auth_message)
 *   client_proof     = client_key XOR client_signature
 *
 * All HMAC/SHA256/argon2id calls delegated to `platform`.
 */
export async function computeClientProof(
  platform: Platform,
  password: string,
  salt: Uint8Array,
  kdfParams: KdfParams,
  authMessage: Uint8Array,
): Promise<ClientProofResult> {
  validateKdfParams(kdfParams);
  const enc = new TextEncoder();
  const passwordBytes = enc.encode(password);
  let saltedPassword: Uint8Array;
  try {
    saltedPassword = await platform.argon2id(passwordBytes, salt, {
      memoryKb: kdfParams.memoryKb,
      time: kdfParams.time,
      parallelism: kdfParams.parallelism,
    });
  } finally {
    passwordBytes.fill(0);
  }
  const clientKey = platform.hmacSha256(saltedPassword, enc.encode('Client Key'));
  const serverKey = platform.hmacSha256(saltedPassword, enc.encode('Server Key'));
  saltedPassword.fill(0);
  const storedKey = platform.sha256(clientKey);
  const clientSignature = platform.hmacSha256(storedKey, authMessage);
  const clientProof = xor(clientKey, clientSignature);
  return { clientProof, serverKey, storedKey, clientKey };
}

/**
 * Verify the server signature: HMAC-SHA256(server_key, auth_message) must
 * equal the `server_signature` returned in `auth_ok`. Constant-time via
 * `platform.timingSafeEqual`.
 */
export function verifyServerSignature(
  platform: Platform,
  serverKey: Uint8Array,
  authMessage: Uint8Array,
  receivedSig: Uint8Array,
): boolean {
  const expected = platform.hmacSha256(serverKey, authMessage);
  if (expected.length !== receivedSig.length) return false;
  return platform.timingSafeEqual(expected, receivedSig);
}
