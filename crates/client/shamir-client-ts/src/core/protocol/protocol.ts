/**
 * SCRAM handshake state machine (auth_init → challenge → client_proof → auth_ok).
 *
 * Operates over a WsFramer + Platform. No platform-specific imports.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { Platform } from '../support/platform.js';
import { WsFramer, encode, decode } from './framing.js';
import {
  buildAuthMessage,
  computeClientProof,
  validateKdfParams,
  verifyServerSignature,
  verifyChallengeIdentity,
  BINDING_MODE_TLS_EXPORTER,
  BINDING_MODE_TLS_NO_EXPORT,
  SUPPORTED_VERSION,
  normalizeUsername,
  type KdfParams,
} from './scram.js';
import { browserWsBinding } from './session/binding.js';
import type { ChannelBinding } from './session/binding.js';
import {
  ChallengeLayoutError,
  ServerIdentityChangedError,
  UnknownServerError,
  printableServerCode,
} from '../support/errors.js';
import { parseAuthDictionaries } from '../support/dictionary/dictionary-snapshot.js';
import type { DictionarySnapshot } from '../support/dictionary/dictionary-cache.js';

/**
 * rmp_serde (the Rust msgpack library) serialises structs as **arrays**
 * (sequences) by default, not maps. The wire format for all handshake
 * messages is therefore positional:
 *
 *   Challenge = [salt, memory_kb, time, parallelism, argon2_version, server_nonce,
 *                server_pub_key, challenge_sig, challenge_rotation]
 *   AuthOk    = [server_signature, server_pub_key, identity_sig, session_id,
 *                expires_at_ns, (ticket slot, ignored), (ticket expiry slot,
 *                ignored), server_query_version?, rotation_in_progress?,
 *                kdf_upgrade_required?, dictionaries?]
 */

  // Positional indices for AuthOk (rmp_serde array layout).
const OK_SERVER_SIG = 0;
const OK_SERVER_PUB = 1;
const OK_IDENTITY_SIG = 2;
const OK_SESSION_ID = 3;
const OK_EXPIRES_AT_NS = 4;
/**
 * FK1-D §4 (task #2333): the optional `dictionaries` tail of the AuthOk
 * array. Per the Rust `WireAuthOk` (`crates/client/shamir-client/src/client/
 * handshake/wire.rs`, fields in order: server_signature, server_pub_key,
 * identity_sig, session_id, expires_at_ns, resumption_ticket?,
 * resumption_expires_at_ns?, server_query_version, rotation_in_progress?,
 * kdf_upgrade_required?, dictionaries), a NEW server ALWAYS serializes
 * `dictionaries` — even an empty Vec — so the ONLY hinted-with-dictionaries
 * form is length 11 and `dictionaries` sits at index 10. A length-9 array is
 * the plain form with `dictionaries` at index 8. A length-10 array is an OLD
 * hinted server whose index 8 is the `rotation_in_progress` payload — it
 * carries NO dictionaries and MUST be skipped (reading index 8 there would
 * misparse the rotation payload and can fail the handshake). The EXACT-LENGTH
 * rule below selects the index only for lengths 9 and 11; every other
 * length yields an empty dictionary list.
 */
export const OK_DICTIONARIES = 8;
export const OK_DICTIONARIES_HINTED = 10;
export type { DictionarySnapshot };


/** Coerce a msgpack-decoded value to `Uint8Array`, else throw with a label.
 * Shared by the `auth_ok` decoder so it enforces the same bytes-or-throw
 * invariant on binary fields.
 */
export function asBytes(v: unknown, what: string): Uint8Array {
  if (v instanceof Uint8Array) return v;
  throw new Error(`${what}: expected binary, got ${typeof v}`);
}

/** Coerce a msgpack-decoded u64 (number or bigint) to `bigint`, else throw
 * with a label. Rejects missing/null and fractional values with a typed
 * `Error` instead of letting a bare `BigInt(...)` cast throw an untyped
 * TypeError/RangeError. Used by the `auth_ok` decoder.
 */
export function asIntegerNs(v: unknown, what: string): bigint {
  if (typeof v === 'bigint') return v;
  if (typeof v === 'number' && Number.isSafeInteger(v)) return BigInt(v);
  throw new Error(`${what}: expected integer, got ${typeof v}`);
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

/** Result of a successful SCRAM handshake.
 *
 * `sessionId` is the fresh activation/family internal identity (echoed in the
 * activation challenge/grant frames); resumption tickets no longer exist.
 */
export interface HandshakeResult {
  sessionId: Uint8Array;
  serverPubKey: Uint8Array;
  expiresAtNs: bigint;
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
   * by the activation exchange (hashed into the HKDF info via
   * `confirmActivation`); not needed after.
   */
  authMessage: Uint8Array;
  /**
   * The raw SCRAM `client_key` derived from the password. REQUIRED by the
   * activation exchange (`confirmActivation` HKDF input). CALLERS MUST WIPE
   * this buffer (fill(0)) as soon as the activation holder key is derived.
   */
  clientKey: Uint8Array;
  /**
   * FK1-D §4: per-repo dictionary snapshots delivered at EVERY
   * authorization (the optional LAST auth_ok member; `[]` when the server
   * predates delivery). Reconnect redelivers them per grant.
   */
  dictionaries: DictionarySnapshot[];
  /** The server's key rotation as signed into the challenge (verified). */
  challengeRotation?: { previousPub: Uint8Array; transitionUntilNs: bigint };
  /** `auth_ok.rotation_in_progress`, when the server sent one. */
  rotationInProgress?: RotationInProgress;
  /** `auth_ok.kdf_upgrade_required`: change the password to upgrade the KDF. */
  kdfUpgradeRequired: boolean;
}

/** The `rotation_in_progress` hint of `auth_ok`: an identity key rotation overlap. */
export interface RotationInProgress {
  previousPub: Uint8Array;
  /** Previous key's signature over the identity input of this login. */
  identitySigPrevious: Uint8Array;
  /** End of the overlap window, unix nanoseconds. */
  transitionUntilNs: bigint;
  rotationProof: Uint8Array;
}

const isBytes = (value: unknown, length: number): value is Uint8Array =>
  value instanceof Uint8Array && value.length === length;

/**
 * `[previous_pub, identity_sig_previous, transition_until_ns, rotation_proof]`.
 * A hint only, never a trust input: another shape (nil, an older server's) is
 * no hint.
 */
function parseRotationHint(raw: unknown): RotationInProgress | undefined {
  if (!Array.isArray(raw) || raw.length !== 4) return undefined;
  const [previousPub, identitySigPrevious, until, rotationProof] = raw as unknown[];
  if (!isBytes(previousPub, 32) || !isBytes(identitySigPrevious, 64) || !isBytes(rotationProof, 64)) return undefined;
  if (typeof until !== 'bigint' && !(typeof until === 'number' && Number.isSafeInteger(until))) return undefined;
  return { previousPub, identitySigPrevious, transitionUntilNs: BigInt(until), rotationProof };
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
 *
 * `refuseUnknownServer` without a `trustedPin` throws
 * {@link UnknownServerError} once the challenge signature is verified, before
 * the password is used. `serverKey` is wiped on every exit, `clientKey` on
 * every failure; on success the caller wipes `clientKey`.
 */
export async function runHandshake(
  platform: Platform,
  framer: WsFramer,
  username: string,
  password: string,
  binding: ChannelBinding | number = browserWsBinding(),
  legacyBindingModeIfNumber?: number,
  trustedPin?: Uint8Array,
  refuseUnknownServer = false,
): Promise<HandshakeResult> {
  const resolved: ChannelBinding = typeof binding === 'number'
    ? { transportKind: binding as ChannelBinding['transportKind'],
        bindingMode: (legacyBindingModeIfNumber ?? BINDING_MODE_TLS_NO_EXPORT) as ChannelBinding['bindingMode'],
        exporter: new Uint8Array(32) }
    : binding;
  // The server signs over its normalised name; both sides must hash the same.
  const normalizedUser = normalizeUsername(username);

  // --- msg1: auth_init ---
  const clientNonce = platform.randomBytes(32);
  const handshakeVersion = SUPPORTED_VERSION;
  // auth_init is a POSITIONAL 4-element MessagePack array (rmp_serde struct
  // layout; handshake.rs::classify_first_frame requires an array of length 4
  // with a string first element).
  framer.send(encode([normalizedUser, clientNonce, resolved.bindingMode, handshakeVersion]));

  // --- msg2: challenge ---
  // The v2 decoder parses the exact marker layout before any slot access.
  const challengeFrame = await framer.recvLoginReply('before the challenge');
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
  if (refuseUnknownServer && trustedPin === undefined) {
    throw new UnknownServerError(platform.sha256(challengeServerPubKey));
  }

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
  const { clientProof, clientKey, serverKey } = await computeClientProof(
    platform,
    password,
    salt,
    kdf,
    authMessage,
  );
  let authenticated = false;
  try {
    // Send as a named map — rmp_serde on the server can decode either
    // array or named-map format for struct deserialization.
    framer.send(encode({ client_proof: clientProof }));

    // --- msg4: auth_ok | error ---
    // rmp_serde AuthOk array: [server_signature, server_pub_key, identity_sig,
    //                           session_id, expires_at_ns, ...]
    const okDecoded: unknown = decode(await framer.recvLoginReply('after the proof'));
    if (!Array.isArray(okDecoded)) {
      // A nil frame decodes to null: reading `.error` on null would throw an
      // untyped TypeError — guard the object shape before the error-map path.
      if (okDecoded !== null && typeof okDecoded === 'object' &&
          typeof (okDecoded as { error?: unknown }).error === 'string') {
        throw new Error(
          `authentication failed: ${printableServerCode((okDecoded as { error: string }).error)}`,
        );
      }
      throw new Error(`auth_ok: unexpected non-array response`);
    }
    const okRaw: unknown[] = okDecoded;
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

    const expiresAtNs = asIntegerNs(okRaw[OK_EXPIRES_AT_NS], 'auth_ok.expires_at_ns');
    // Slots 5/6 (legacy resumption-ticket bytes/expiry) are ignored: no tickets
    // exist anymore — the server sends empty bytes / 0 there and they are never
    // exposed to callers.

    // Positional index 7: server_query_version (u8, default 0).
    const serverQueryVersion =
      typeof okRaw[7] === 'number' ? okRaw[7] : 0;

    // FK1-D §4: the optional `dictionaries` tail, selected by EXACT array
    // length (see the OK_DICTIONARIES doc above): length 11 = hinted form with
    // dictionaries at index 10; length 9 = plain form with dictionaries at
    // index 8. Length 10 is an OLD hinted server (rotation payload at index 8,
    // no dictionaries) and is skipped; any other length is a pre-delivery
    // server — the dictionary list stays empty.
    const dictionaries =
      okRaw.length === OK_DICTIONARIES_HINTED + 1
        ? parseAuthDictionaries(okRaw[OK_DICTIONARIES_HINTED])
        : okRaw.length === OK_DICTIONARIES + 1
          ? parseAuthDictionaries(okRaw[OK_DICTIONARIES])
          : [];

    // Slots 8/9 are the login hints in the 11-slot layout (and the older
    // 10-slot one); the 9-slot layout carries dictionaries at 8 instead.
    const hinted = okRaw.length === OK_DICTIONARIES_HINTED || okRaw.length === OK_DICTIONARIES_HINTED + 1;
    const rotationInProgress = hinted ? parseRotationHint(okRaw[8]) : undefined;
    const kdfUpgradeRequired = hinted && okRaw[9] === true;

    authenticated = true;
    return {
      sessionId, serverPubKey, identitySig, expiresAtNs, serverQueryVersion, authMessage, clientKey,
      dictionaries, kdfUpgradeRequired,
      ...(rotationInProgress === undefined ? {} : { rotationInProgress }),
      ...(rotationChain === undefined ? {} : { challengeRotation: rotationChain }),
    };
  } finally {
    serverKey.fill(0);
    if (!authenticated) clientKey.fill(0);
  }
}
