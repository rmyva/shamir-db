/**
 * SCRAM handshake state machine (auth_init → challenge → client_proof → auth_ok).
 *
 * Operates over a WsFramer + Platform. No platform-specific imports.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { Platform } from '../support/platform.js';
import { WsFramer, encode, decode, CleanReceiveCloseError } from './framing.js';
import {
  buildAuthMessage,
  computeClientProof,
  validateKdfParams,
  verifyServerSignature,
  verifyChallengeIdentity,
  BINDING_MODE_TLS_EXPORTER,
  BINDING_MODE_TLS_NO_EXPORT,
  SUPPORTED_VERSION,
  type KdfParams,
} from './scram.js';
import { browserWsBinding } from './session/binding.js';
import type { ChannelBinding } from './session/binding.js';
import { ChallengeLayoutError, HandshakeVersionMismatchError, ServerIdentityChangedError } from '../support/errors.js';

/**
 * rmp_serde (the Rust msgpack library) serialises structs as **arrays**
 * (sequences) by default, not maps. The wire format for all handshake
 * messages is therefore positional:
 *
 *   Challenge = [salt, memory_kb, time, parallelism, argon2_version, server_nonce,
 *                server_pub_key, challenge_sig, challenge_rotation]
 *   AuthOk    = [server_signature, server_pub_key, identity_sig, session_id,
 *                expires_at_ns, resumption_ticket?, resumption_expires_at_ns?,
 *                server_query_version?]
 *   ResumeOk  = [session_id, expires_at_ns, resumption_ticket?,
 *                resumption_expires_at_ns?, server_query_version?]
 */

  // Positional indices for AuthOk (rmp_serde array layout).
const OK_SERVER_SIG = 0;
const OK_SERVER_PUB = 1;
const OK_IDENTITY_SIG = 2;
const OK_SESSION_ID = 3;
const OK_EXPIRES_AT_NS = 4;


/**
 * Positional indices for ResumeOk (rmp_serde array layout). Matches the field
 * order of `ResumeOkWire` in `crates/server/shamir-server/src/connection/wire.rs`
 * (and `WireResumeOk` in `crates/client/shamir-client/src/wire_frames.rs`). Trailing
 * fields are `#[serde(default)]` on the server side, so a server that omits
 * them produces a shorter array — callers read indices 2..4 defensively.
 */
export const RESUME_OK_SESSION_ID = 0;
export const RESUME_OK_EXPIRES_AT_NS = 1;
export const RESUME_OK_RESUMPTION_TICKET = 2;
export const RESUME_OK_RESUMPTION_EXPIRES_AT_NS = 3;
export const RESUME_OK_SERVER_QUERY_VERSION = 4;

/**
 * Coerce a msgpack-decoded value to `Uint8Array`, else throw with a label.
 * Shared by the `auth_ok` and `resume_ok` decoders so both enforce the same
 * bytes-or-throw invariant on binary fields.
 */
export function asBytes(v: unknown, what: string): Uint8Array {
  if (v instanceof Uint8Array) return v;
  throw new Error(`${what}: expected binary, got ${typeof v}`);
}

function parseRotationChain(bytes: Uint8Array): { previousPub: Uint8Array; transitionUntilNs: bigint; rotationProof: Uint8Array } | undefined {
  if (bytes.length === 0) return undefined;
  let offset = 0;
  const read = (): number => { if (offset >= bytes.length) throw new ChallengeLayoutError('truncated rotation chain'); return bytes[offset++]; };
  const uintN = (n: number): bigint => { let out = 0n; for (let i = 0; i < n; i++) out = (out << 8n) | BigInt(read()); return out; };
  const array = read();
  let count: number;
  if ((array & 0xf0) === 0x90) count = array & 0x0f;
  else if (array === 0xdc) count = Number(uintN(2));
  else if (array === 0xdd) { const n = uintN(4); if (n > 3n) throw new ChallengeLayoutError('rotation array too large'); count = Number(n); }
  else throw new ChallengeLayoutError('rotation chain must be array');
  if (count !== 3) throw new ChallengeLayoutError('rotation chain must have three elements');
  const bin = (): Uint8Array => {
    const marker = read();
    let len: bigint;
    if (marker === 0xc4) len = uintN(1);
    else if (marker === 0xc5) len = uintN(2);
    else if (marker === 0xc6) len = uintN(4);
    else throw new ChallengeLayoutError('rotation chain fields must be bin');
    if (len > BigInt(bytes.length - offset)) throw new ChallengeLayoutError('invalid rotation bin');
    const value = bytes.slice(offset, offset + Number(len)); offset += Number(len); return value;
  };
  const previousPub = bin();
  const marker = read();
  let deadline: bigint;
  if (marker <= 0x7f) deadline = BigInt(marker);
  else if (marker === 0xcc) deadline = uintN(1);
  else if (marker === 0xcd) deadline = uintN(2);
  else if (marker === 0xce) deadline = uintN(4);
  else if (marker === 0xcf) deadline = uintN(8);
  else throw new ChallengeLayoutError('rotation deadline must be unsigned');
  const rotationProof = bin();
  if (offset !== bytes.length || previousPub.length !== 32 || rotationProof.length !== 64) throw new ChallengeLayoutError('invalid rotation chain length');
  return { previousPub, transitionUntilNs: deadline, rotationProof };
}
interface ChallengeV2 {
  salt: Uint8Array; memoryKb: number; time: number; parallelism: number; argon2Version: number;
  serverNonce: Uint8Array; serverPubKey: Uint8Array; challengeSig: Uint8Array;
  rotation: Uint8Array;
}

function parseChallengeV2(bytes: Uint8Array): ChallengeV2 {
  let offset = 0;
  const byte = (): number => { if (offset >= bytes.length) throw new ChallengeLayoutError('truncated MessagePack'); return bytes[offset++]; };
  const uintN = (count: number): bigint => { let n = 0n; for (let i = 0; i < count; i++) n = (n << 8n) | BigInt(byte()); return n; };
  const arrayLength = (): number => {
    const marker = byte();
    if ((marker & 0xf0) === 0x90) return marker & 0x0f;
    if (marker === 0xdc) {
      const count = uintN(2);
      if (count > BigInt(bytes.length)) throw new ChallengeLayoutError('array length exceeds frame');
      return Number(count);
    }
    if (marker === 0xdd) {
      const count = uintN(4);
      if (count > BigInt(bytes.length)) throw new ChallengeLayoutError('array length exceeds frame');
      return Number(count);
    }
    throw new ChallengeLayoutError('expected MessagePack array');
  };
  const bin = (): Uint8Array => {
    const marker = byte();
    let len: bigint;
    if (marker === 0xc4) len = uintN(1);
    else if (marker === 0xc5) len = uintN(2);
    else if (marker === 0xc6) len = uintN(4);
    else throw new ChallengeLayoutError('expected MessagePack bin marker');
    if (len > BigInt(bytes.length - offset)) throw new ChallengeLayoutError('truncated bin field');
    const value = bytes.slice(offset, offset + Number(len)); offset += Number(len); return value;
  };
  const uint = (): bigint => {
    const marker = byte();
    if (marker <= 0x7f) return BigInt(marker);
    if (marker === 0xcc) return uintN(1);
    if (marker === 0xcd) return uintN(2);
    if (marker === 0xce) return uintN(4);
    if (marker === 0xcf) return uintN(8);
    throw new ChallengeLayoutError('expected unsigned integer marker');
  };
  const rootLen = arrayLength();
  if (rootLen !== 9) throw new ChallengeLayoutError('expected exactly 9 elements');
  const salt = bin(); const memory = uint(); const time = uint(); const parallelism = uint(); const argonVersion = uint();
  const serverNonce = bin(); const serverPubKey = bin(); const challengeSig = bin(); const rotation = bin();
  if (offset !== bytes.length) throw new ChallengeLayoutError('trailing bytes after challenge');
  for (const [name, value, max] of [['memory_kb', memory, 0xffff_ffffn], ['time', time, 0xffff_ffffn], ['parallelism', parallelism, 0xffff_ffffn], ['argon2_version', argonVersion, 0xffn]] as const) {
    if (value > max) throw new ChallengeLayoutError(`${name} out of range`);
  }
  if (salt.length !== 16 || serverNonce.length !== 32 || serverPubKey.length !== 32 || challengeSig.length !== 64) throw new ChallengeLayoutError('invalid binary field length');
  return { salt, memoryKb: Number(memory), time: Number(time), parallelism: Number(parallelism), argon2Version: Number(argonVersion), serverNonce, serverPubKey, challengeSig, rotation };
}

export interface HandshakeResult {
  sessionId: Uint8Array;
  serverPubKey: Uint8Array;
  expiresAtNs: bigint;
  /** Optional resumption ticket for fast reconnection (if server issued one). */
  resumptionTicket?: Uint8Array;
  resumptionExpiresAtNs?: bigint;
  /**
   * Max query-language version this server supports. `0` means the server
   * predates query-lang negotiation (pre-v2). Positional index 7 in the
   * AuthOk array.
   */
  serverQueryVersion: number;
  /**
   * The server's 64-byte Ed25519 `identity_sig` (auth_ok positional index 2).
   * Consumed by the session layer's identity verification; not needed after.
   */
  identitySig: Uint8Array;
  /**
   * The canonical SCRAM `auth_message` bytes this handshake built. Consumed
   * by the session layer's identity verification (the auth_message is part of
   * the signed identity input); not needed after.
   */
  authMessage: Uint8Array;
}

/**
 * Run the 4-message SCRAM-Argon2id handshake over `framer`.
 * Throws on any validation or crypto failure.
 *
 * `binding` defaults to the WebSocket/browser profile
 * (`browserWsBinding()`: `TRANSPORT_KIND_WS`/`BINDING_MODE_TLS_NO_EXPORT`).
 * A legacy numeric form is also accepted: a bare `transportKind` number plus
 * an optional `legacyBindingModeIfNumber` (default
 * `BINDING_MODE_TLS_NO_EXPORT`) — kept so existing callers (the
 * `protocol.test.ts` guard tests) need no change. In the numeric form the
 * exporter is zero-filled. The binding's exporter is part of the SCRAM
 * `auth_message`: all-zero for non-exporter profiles (browser/IPC/legacy),
 * the real TLS exporter for binding mode 0x01.
 */
export async function runHandshake(
  platform: Platform,
  framer: WsFramer,
  username: string,
  password: string,
  binding: ChannelBinding | number = browserWsBinding(),
  legacyBindingModeIfNumber?: number,
  trustedPin?: Uint8Array,
): Promise<HandshakeResult> {
  const resolved: ChannelBinding = typeof binding === 'number'
    ? { transportKind: binding as ChannelBinding['transportKind'],
        bindingMode: (legacyBindingModeIfNumber ?? BINDING_MODE_TLS_NO_EXPORT) as ChannelBinding['bindingMode'],
        exporter: new Uint8Array(32) }
    : binding;
  // Server normalises the username (PRECIS UsernameCaseMapped + NFC).
  // We send the NFC form so the two byte strings agree for ASCII usernames.
  const normalizedUser = username.normalize('NFC');

  // --- msg1: auth_init ---
  const clientNonce = platform.randomBytes(32);
  const handshakeVersion = SUPPORTED_VERSION;
  framer.send(
    encode({
      user: normalizedUser,
      client_nonce: clientNonce,
      binding_mode: resolved.bindingMode,
      version: handshakeVersion,
    }),
  );

  // --- msg2: challenge ---
  // The v2 decoder parses the exact marker layout before any slot access.
  const challengeFrame = await framer.recv().catch((error: unknown) => {
    if (error instanceof CleanReceiveCloseError) throw new HandshakeVersionMismatchError();
    throw error;
  });
  let challenge: ChallengeV2;
  try { challenge = parseChallengeV2(challengeFrame); }
  catch (error) { if (error instanceof ChallengeLayoutError) throw error; throw new ChallengeLayoutError('malformed challenge'); }
  const { salt, serverNonce, challengeServerPubKey, challengeSig, rotation } = {
    salt: challenge.salt, serverNonce: challenge.serverNonce,
    challengeServerPubKey: challenge.serverPubKey, challengeSig: challenge.challengeSig,
    rotation: challenge.rotation,
  };
  const kdf: KdfParams = { memoryKb: challenge.memoryKb, time: challenge.time,
    parallelism: challenge.parallelism, argon2Version: challenge.argon2Version };
  const rotationChain = parseRotationChain(rotation);
  // Preserve the established KDF-policy error classification for a valid wire
  // layout; identity verification still precedes every password-derived step.
  validateKdfParams(kdf);
  const signedExporter = resolved.bindingMode === BINDING_MODE_TLS_EXPORTER ? resolved.exporter : new Uint8Array(32);
  verifyChallengeIdentity(platform, {
    serverPubKey: challengeServerPubKey, challengeSig, clientNonce, serverNonce, salt, kdf,
    transportKind: resolved.transportKind, bindingMode: resolved.bindingMode,
    tlsExporterOrZeros: signedExporter, trustedPin, rotation: rotationChain,
  });

  // --- msg3: client_proof ---
  // Send as array too: [client_proof_bytes]
  const authMessage = buildAuthMessage(normalizedUser, clientNonce, {
    serverNonce,
    salt,
    kdf,
    transportKind: resolved.transportKind,
    bindingMode: resolved.bindingMode,
    supportedVersion: handshakeVersion,
    tlsExporterOrZeros: signedExporter,
  });
  const { clientProof, serverKey } = await computeClientProof(
    platform,
    password,
    salt,
    kdf,
    authMessage,
  );
  // Send as a named map — rmp_serde on the server can decode either
  // array or named-map format for struct deserialization.
  framer.send(encode({ client_proof: clientProof }));

  // --- msg4: auth_ok | error ---
  // rmp_serde AuthOk array: [server_signature, server_pub_key, identity_sig,
  //                           session_id, expires_at_ns, ...]
  const okRaw = decode(await framer.recv()) as unknown[] | { error?: string };
  if (!Array.isArray(okRaw)) {
    const errMap = okRaw as { error?: string };
    if (typeof errMap.error === 'string') {
      throw new Error(`authentication failed: ${errMap.error}`);
    }
    throw new Error(`auth_ok: unexpected non-array response`);
  }
  const serverSignature = asBytes(okRaw[OK_SERVER_SIG], 'auth_ok.server_signature');
  const sessionId = asBytes(okRaw[OK_SESSION_ID], 'auth_ok.session_id');
  const serverPubKey = asBytes(okRaw[OK_SERVER_PUB], 'auth_ok.server_pub_key');
  const identitySig = asBytes(okRaw[OK_IDENTITY_SIG], 'auth_ok.identity_sig');
  if (identitySig.length !== 64) {
    throw new Error('auth_ok.identity_sig must be 64 bytes');
  }

  if (!platform.timingSafeEqual(serverPubKey, challengeServerPubKey)) {
    throw new ServerIdentityChangedError('pin_mismatch', 'auth_ok key differs from signed challenge key');
  }
  if (!verifyServerSignature(platform, serverKey, authMessage, serverSignature)) {
    throw new Error('server signature verification failed (MITM?)');
  }
  if (sessionId.length !== 32) {
    throw new Error('auth_ok.session_id must be 32 bytes');
  }

  const expiresAtNs = BigInt(okRaw[OK_EXPIRES_AT_NS] as number | bigint);

  // Optional trailing fields: resumption_ticket, resumption_expires_at_ns
  const resumptionTicket =
    okRaw[5] instanceof Uint8Array ? okRaw[5] : undefined;
  const resumptionExpiresAtNs =
    okRaw[6] !== undefined && okRaw[6] !== null
      ? BigInt(okRaw[6] as number | bigint)
      : undefined;

  // Positional index 7: server_query_version (u8, default 0).
  const serverQueryVersion =
    typeof okRaw[7] === 'number' ? okRaw[7] : 0;

  return { sessionId, serverPubKey, identitySig, expiresAtNs, resumptionTicket, resumptionExpiresAtNs, serverQueryVersion, authMessage };
}
