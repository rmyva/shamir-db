/**
 * Subscribe wire types — type-only mirror of
 * `crates/query/shamir-query-types/src/subscribe/`.
 *
 * Pure type declarations; the constructor code that assembles these
 * shapes lives in `../../builders/subscribe.js`.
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

/** Externally-tagged enum (serde default). */
export type DeliverMode =
  | 'records'
  | 'keys'
  | { batch: { batch: BatchRequest; bind?: Record<string, FilterValue> } }
  | { call: CallOp };

/** A u64 subscription id / sequence / version at the JS boundary. */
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

/** One flat typed fault carried by a refused subscribe grant. */
export interface GrantWireFault {
  readonly code: number | `unknown_fault(${string})`;
  readonly repo?: bigint;
  readonly path?: readonly (number | bigint)[];
  readonly opTrace?: readonly bigint[];
  readonly rowIndex?: bigint;
  readonly column?: bigint;
  readonly iterationIndex?: bigint;
  readonly grammarMember?: bigint;
  readonly numericLimit?: bigint;
  readonly faults?: readonly GrantWireFault[];
}

/** A successful or per-alias-refused subscription grant value. */
export interface SubscribeGrant {
  readonly subscriptionGrant: true;
  readonly sourcesCount: bigint;
  readonly sub?: SubId;
  readonly error?: GrantWireFault;
  /** Opaque repository lineage identifier; absent on older servers. */
  readonly lineageId?: string;
  /** Exact repository history epoch; absent on older servers. */
  readonly historyEpoch?: bigint;
}

/** An unsubscribe grant echoes the original unsigned subscription id. */
export interface UnsubscribeGrant {
  readonly unsubscribeGrant: true;
  readonly subId: SubId;
}

/** A grant returned by the legacy named-reply projection. */
export interface NamedSubscribeGrant {
  readonly subscriptionGrant: boolean;
  readonly sourcesCount: number | bigint;
  readonly sub?: number | bigint;
  readonly error?: unknown;
  readonly lineage_id?: string;
  readonly history_epoch?: bigint;
}

/** Grant value as publicly projected in a numeric result slot. */
export type SubscriptionGrantValue = SubscribeGrant | UnsubscribeGrant;

/** Numeric union decoded at a designated result value slot. */
export type NumericSubscriptionResultValue =
  | { readonly tag: 9; readonly grant: SubscribeGrant }
  | { readonly tag: 10; readonly grant: UnsubscribeGrant };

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
