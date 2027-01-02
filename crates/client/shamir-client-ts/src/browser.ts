import { ShamirClient } from './core/client/client.js';
import { BrowserPlatform } from './platform/browser.js';
import type { ConnectOptions } from './core/types/connection.js';
import type {
  KeyLoginConnectOptions,
  KeyLoginOpenOptions,
  ReconnectOptions,
  ReconnectSessionOptions,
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
 * Open an authenticated ShamirDB connection from a browser.
 * Uses native WebSocket and WebCrypto / argon2-browser.
 */
export async function connect(opts: ConnectOptions): Promise<ShamirClient> {
  if (!opts || typeof opts !== 'object') throw new ShamirDbError('invalid_request', 'Invalid connection options');
  return ShamirClient.connect(BrowserPlatform, opts);
}

/**
 * Primary login with an Ed25519 credential key. The caller must pass a
 * credential obtained from `generateBrowserKeyCredential` /
 * `loadBrowserKeyCredential` after `detectBrowserKeySupport` returned ok;
 * unsupported environments return the typed `BrowserCredentialResult` /
 * `BrowserKeySupport` failure. Never falls back to password login.
 */
export async function connectWithKey(opts: KeyLoginConnectOptions): Promise<ShamirClient> {
  return ShamirClient.connectWithKey(BrowserPlatform, opts);
}

/**
 * Reconnect with the in-memory session state of a live `ShamirClient`
 * (`reconnectState()`: handle, holder, server pin); a lost or rejected
 * reconnect surfaces as `ReconnectRequiredError` — primary login required,
 * never an automatic fallback.
 */
export async function reconnect(opts: ReconnectOptions): Promise<ShamirClient> {
  return ShamirClient.reconnect(BrowserPlatform, opts);
}

export * from './platform/browser-key/index.js';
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
  ReconnectOptions,
  ReconnectSessionOptions,
  ReconnectState,
};
export type { SubscriptionEvent } from './core/client/subscription-router.js';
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
export type { TxOpened, ScramUserCreated, LogoutOptions } from './core/client/client.js';
export type { RunLiveOptions, RunLiveResult, Db, Tx } from './core/client/db.js';
export * from './core/builders/index.js';
export * from './core/builders/admin/schema-migration/index.js';
export * from './core/builders/admin/activity/index.js';
export * from './core/builders/admin/auth-key/index.js';
export type * from './core/types/index.js';
