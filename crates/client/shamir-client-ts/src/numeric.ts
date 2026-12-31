/**
 * `@shamir/client/numeric` — the numeric wire without the TypeScript session,
 * for a host with its own transport (the Node package).
 *
 * - `createNumericExecutor(transport)` — batches, transactions, cursors,
 *   point reads and subscription pushes with public names on both sides.
 * - `DictionaryCache` / `decodeDictionarySnapshots` — seed the executor with
 *   the dictionaries the host's authorization delivered.
 * - `decodeDbReply` — a numeric `DbResponse` that carries no names.
 * - `activityRequest` — the one request `@shamir/client` does not export.
 * - `refusedRequest` — marks a refusal behind which writes may have run.
 * - `signBatchOp`, `requestChangesSince`, `resolvePrincipal`, `backupReceipt`,
 *   `exportStarted` / `exportState` / `exportCancelled`, `readLog`, `readAudit`,
 *   `serverMetrics` — the bodies of the `ShamirClient` calls of those names, for
 *   a host that sends for itself.
 * - `encodeReplRequest` / `decodeReplResponse` — the replication pull frames,
 *   which carry no names to resolve.
 */

export {
  createNumericExecutor,
  type NumericExecutor,
  type NumericTransport,
} from './core/support/dictionary/numeric/executor.js';
export { DictionaryCache } from './core/support/dictionary/dictionary-cache.js';
export { decodeDictionarySnapshots } from './core/support/dictionary/dictionary-snapshot.js';
export { activityRequest } from './core/builders/admin/activity/wire.js';
export { refusedRequest } from './core/client/api/repeatable.js';
export { signBatchOp } from './core/client/api/signing.js';
export { resolvePrincipal } from './core/client/api/internals.js';
export {
  backupReceipt, exportStarted, exportState, exportCancelled, readAudit, readLog, serverMetrics,
} from './core/client/api/operator.js';
export { requestChangesSince } from './core/receipts/changes-since.js';
export { decodeDbReply } from './core/support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
export {
  decodeReplResponse,
  encodeReplRequest,
} from './core/support/wire-dict/adapters/impl/c4l/repl-roots.js';
