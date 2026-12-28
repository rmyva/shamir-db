/**
 * In-memory state of an opened session (SCRAM+activation, key login, or
 * reconnect). No resumption tickets exist: reconnect uses the session handle
 * plus a fresh challenge/proof exchange.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { WsFramer } from '../framing.js';
import type { ChannelBinding } from './binding.js';
import type { DictionaryCache } from '../../support/dictionary/dictionary-cache.js';
import type { HolderSigner } from '../../../session-wire/credential.js';
import type { SessionHandle } from '../../../session-wire/proof.js';
import type { RotationInProgress } from '../protocol.js';

/**
 * Plain data produced by a successful session open; the ShamirClient
 * constructor consumes it.
 *
 * SECRET HANDLING: `handle` and `holder` are in-memory secrets. They are
 * never persisted, never logged, and never appear in error messages; the
 * underlying wire types redact them in `toString` / `toJSON`. Do not add
 * logging of any field here.
 */
export interface SessionOpened {
  framer: WsFramer;
  /** In-memory session handle secret (32 bytes); never persisted/logged. */
  handle: SessionHandle;
  /** Session generation (incremented per reconnect grant). */
  generation: bigint;
  generationNonce: Uint8Array;
  connectionNonce: Uint8Array;
  /** In-memory holder signer (MAC or Ed25519 key); never persisted/logged. */
  holder: HolderSigner;
  /** Activation/family internal identity (also auth_ok.session_id); used for the admin HMAC key + changePassword. */
  internalIdentity: Uint8Array;
  serverPubKey: Uint8Array;
  expiresAtNs: bigint;
  /**
   * Query-language major NEGOTIATED at the connection (highest common major
   * of the client's range and the grant's announced range). Every request
   * carries it; a grant with no common major never opens a session.
   */
  serverQueryVersion: number;
  /** NFC-normalised username; undefined on reconnected sessions without one. */
  normalizedUser: string | undefined;
  binding: ChannelBinding;
  /**
   * Pin of this session's server identity: SHA256(serverPubKey). Persist it
   * and pass it back as `trustedPin` on later connections.
   */
  trustedPin: Uint8Array;
  /**
   * FK1-D §4: dictionary cache filled from the snapshots delivered with the
   * session grant (wholesale replace on a fresh auth or reconnect grant).
   */
  dictionaries: DictionaryCache;
  /** Session audience bound into the activation transcript. */
  audience: string;
  /** Transcript origin (web origin only; undefined on non-browser transports). */
  origin?: string;
  /** Server identity key version when known (key login / reconnect). */
  serverIdentityVersion?: bigint;
  /** `auth_ok` hints of a password login; absent otherwise. */
  rotationInProgress?: RotationInProgress;
  kdfUpgradeRequired?: boolean;
}
