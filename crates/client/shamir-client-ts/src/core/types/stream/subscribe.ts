/**
 * Subscribe wire types — type-only mirror of
 * `crates/query/shamir-query-types/src/subscribe/`.
 *
 * Pure type declarations; the constructor code that assembles these
 * shapes lives in `../../builders/subscribe.ts`.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { Filter, FilterValue } from '../read/filter.js';
import type { BatchRequest } from '../write/batch.js';
import type { CallOp } from '../write/call.js';
import type { TableRefWire } from '../read/query.js';

// ── EventMask ───────────────────────────────────────────────────────

/** Which mutation events to subscribe to. Mirrors `EventMask` (serde `rename_all = "snake_case"`). */
export type EventMask = 'all' | 'put' | 'delete';

// ── SubscriptionSource ──────────────────────────────────────────────

/**
 * One table + filter + event combination to watch.
 * `table` uses the same wire format as `ReadQuery.from` — bare string
 * for repo "main", or `[repo, table]` tuple (custom serde on `TableRef`).
 */
export interface SubscriptionSource {
  table: TableRefWire;
  filter?: Filter;
  events?: EventMask;
}

// ── DeliverMode ─────────────────────────────────────────────────────

/**
 * Externally-tagged enum (serde default). Unit variants serialize as
 * bare strings; newtype variants as `{ "variant": data }`.
 */
export type DeliverMode =
  | 'records'
  | 'keys'
  | { batch: { batch: BatchRequest; bind?: Record<string, FilterValue> } }
  | { call: CallOp };

/**
 * A u64 subscription id / sequence / version at the JS boundary: a safe
 * non-negative number, or a bigint for values past 2^53 (never a lossy
 * `Number` projection; normalized identically in both routers, the
 * handle, `unsubscribe` and `from_version`).
 */
export type SubId = number | bigint;

// ── SubscribeOp ─────────────────────────────────────────────────────

/** Wire shape for a subscribe batch operation. */
export interface SubscribeOp {
  subscribe: SubscriptionSource[];
  deliver?: DeliverMode;
  initial?: boolean;
  from_version?: SubId;
  /** Name the table incarnation on every change (older servers refuse the member). */
  incarnations?: boolean;
}

// ── UnsubscribeOp ───────────────────────────────────────────────────

/** Wire shape for an unsubscribe batch operation. */
export interface UnsubscribeOp {
  unsubscribe: SubId;
}

// ── Push envelope (server → client) ────────────────────────────────

/** Kind of push message from the server. */
export type PushKind = 'event' | 'gap' | 'slow_consumer' | 'ready' | 'closed';

/** Server push envelope for a subscription. */
export interface PushEnvelope {
  push: PushKind;
  sub: SubId;
  seq: SubId;
  data?: Uint8Array;
  gap_at?: SubId;
}
