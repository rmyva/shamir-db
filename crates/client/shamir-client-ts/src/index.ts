import { ShamirClient } from './core/client/client.js';

import { NodePlatform } from './platform/node.js';
import { NodeSessionPlatform } from './platform/session/native-platform.js';
import type { ConnectOptions, ConnectLocalOptions } from './core/types/connection.js';
import type {
  KeyLoginConnectOptions,
  KeyLoginOpenOptions,
  KeyLoginLocalOptions,
  ReconnectOptions,
  ReconnectSessionOptions,
  ReconnectLocalOptions,
  ReconnectState,
} from './core/protocol/session/index.js';
import { SessionHandle } from './session-wire/proof.js';
import {
  Ed25519Keypair,
  Ed25519HolderSigner,
  MacHolderSigner,
  createEd25519HolderSigner,
  createMacHolderSigner,
  type Ed25519KeyHandle,
  type HolderSigner,
  type HolderKind,
} from './session-wire/credential.js';
import type { SessionGrant, ServerSessionFrame } from './session-wire/session.js';
import { ShamirDbError } from './core/support/errors.js';

/**
 * Open an authenticated ShamirDB connection from Node.js.
 * Uses `ws` for the socket and `node:crypto` for HMAC/SHA256.
 */
export async function connect(opts: ConnectOptions): Promise<ShamirClient> {
  if (!opts || typeof opts !== 'object') throw new ShamirDbError('invalid_request', 'Invalid connection options');
  return ShamirClient.connect(NodeSessionPlatform, opts);
}

/**
 * Open an authenticated ShamirDB connection over local IPC (Unix domain
 * socket / Windows Named Pipe, spec TRANSPORT_UNIX.md) from Node.js. No
 * TLS — the OS-level access boundary (file permissions / DACL, enforced
 * server-side) stands in for transport encryption. Node-only: NOT exported
 * from `browser.ts` — a browser sandbox has no filesystem/pipe access.
 */
export async function connectLocal(opts: ConnectLocalOptions): Promise<ShamirClient> {
  return ShamirClient.connectLocal(NodePlatform, opts);
}

/**
 * Primary login with an Ed25519 credential key
 * (hello → challenge → proofs → grant) from Node.js.
 */
export async function connectWithKey(opts: KeyLoginConnectOptions): Promise<ShamirClient> {
  return ShamirClient.connectWithKey(NodeSessionPlatform, opts);
}

/**
 * Key login over local IPC (Unix domain socket / Windows Named Pipe).
 * Node-only: NOT exported from `browser.ts`.
 */
export async function connectLocalWithKey(opts: KeyLoginLocalOptions): Promise<ShamirClient> {
  return ShamirClient.connectWithKey(NodePlatform, opts);
}

/**
 * Reconnect with the in-memory session state of a live `ShamirClient`
 * (`reconnectState()`: handle, holder, server pin). No resumption
 * tickets exist; a lost or rejected reconnect surfaces as
 * `ReconnectRequiredError` — primary login required, never an automatic
 * fallback.
 */
export async function reconnect(opts: ReconnectOptions): Promise<ShamirClient> {
  return ShamirClient.reconnect(NodeSessionPlatform, opts);
}

/**
 * Reconnect over local IPC (Unix domain socket / Windows Named Pipe) using
 * the in-memory session handle + holder. Node-only: NOT exported from
 * `browser.ts`.
 */
export async function reconnectLocal(opts: ReconnectLocalOptions): Promise<ShamirClient> {
  return ShamirClient.reconnectLocal(NodePlatform, opts);
}

export * from './core/protocol/rest/index.js';
export { SessionHandle };
export {
  Ed25519Keypair,
  Ed25519HolderSigner,
  MacHolderSigner,
  createEd25519HolderSigner,
  createMacHolderSigner,
};
export type {
  Ed25519KeyHandle,
  HolderSigner,
  HolderKind,
  SessionGrant,
  ServerSessionFrame,
  KeyLoginConnectOptions,
  KeyLoginOpenOptions,
  KeyLoginLocalOptions,
  ReconnectOptions,
  ReconnectSessionOptions,
  ReconnectState,
};
export { VisibilityError } from './core/visibility/errors.js';
export type { TransactionResult, TransactionOptions } from './core/visibility/types.js';
export {
  extractReceipts,
  reconcileReceipts,
  executeWithReceipts,
  decodeChangesSince,
} from './core/receipts/index.js';
export type {
  AliasReceipt,
  ChangesSinceEvent,
  ChangesSinceRecordChange,
  ChangesSinceResult,
  RepoObservation,
} from './core/receipts/index.js';
export { ShamirClient };
export {
  ShamirDbError,
  SubscriptionEndedError,
  SubscriptionOverflowError,
  ShamirTimeoutError,
  ServerIdentityChangedError,
  UnknownServerError,
  PasswordChangedError,
  LoggedOutError,
  ChallengeLayoutError,
  HandshakeVersionMismatchError,
  LoginRefusedError,
  SessionAuthError,
  ReconnectRequiredError,
  QueryVersionIncompatibleError,
  ConnectionLostError,
  WebTransportUnavailableError,
  ShamirServerError,
  ShamirAbortError,
  isOutcomeUnknown,
  RestConfigError,
  RestNonceReuseError,
  RestHttpError,
  RestNotSentError,
  RestUnknownOutcomeError,
  isRetryableCode,
  isVersionConflict,
  faultCodeClientAction,
  isCursorHandleLost,
  RETRYABLE_ERROR_CODES,
} from './core/support/errors.js';
export type {
  FaultClientAction,
  FieldFault,
  PendingRotation,
  RequestOutcome,
  SubscriptionEndReason,
} from './core/support/errors.js';
export type { CallOptions } from './core/client/client.js';
export type { RotationInProgress } from './core/protocol/protocol.js';
// The client signs gated operations itself (`client.signOp`); these are for special cases.
export { canonicalBatchOp, canonicalDbRequest } from './core/protocol/hmac.js';
export type { BatchCanonicalOp, DbCanonicalOp } from './core/protocol/hmac.js';
export type {
  TxOpened,
  ScramUserCreated,
  SuperuserSet,
  ReplicatorSet,
  LogoutOptions,
} from './core/client/client.js';
export { SubscriptionRouter } from './core/client/subscription-router.js';
export type { SubscriptionEvent } from './core/client/subscription-router.js';
export { SubscriptionHandle } from './core/client/subscription-handle.js';
export { CursorIterator } from './core/client/cursor-iterator.js';
export type { ConnectLocalOptions };
export { Db, Tx } from './core/client/db.js';
export type { RunLiveOptions, RunLiveResult } from './core/client/db.js';
export * from './core/builders/index.js';
export * from './core/builders/admin/schema-migration/index.js';
export * from './core/builders/admin/activity/index.js';
export * from './core/builders/admin/auth-key/index.js';
export type * from './core/types/index.js';
