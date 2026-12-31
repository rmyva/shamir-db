/**
 * Replication DDL operation builders — the CODE that constructs the wire
 * shapes declared in `../types/replication.ts`. Mirrors
 * `crates/query/shamir-query-types/src/admin/types/repl_ops.rs` and the fluent
 * Rust builders in `crates/query/shamir-query-builder/src/ddl/replication.rs`.
 *
 * Profile, publication and subscription drops are HMAC-gated; their builders
 * require a signer. Other replication constructors preserve wire-only behavior.
 *
 * PLATFORM-AGNOSTIC.
 */

import type {
  ReplScope,
  ReplDirection,
  ReplMode,
  ReplStream,
  SubAction,
  CreateReplicationProfileOp,
  DropReplicationProfileOp,
  CreatePublicationOp,
  DropPublicationOp,
  CreateSubscriptionOp,
  DropSubscriptionOp,
  AlterSubscriptionOp,
  ListPublicationsOp,
  ListSubscriptionsOp,
  ReplicationStatusOp,
  ListJournalHoldsOp,
  CancelJournalHoldOp,
  ReplHelloRequest,
  ReplPullRequest,
} from '../../types/stream/replication.js';
import type { HmacSigner } from '../../types/schema/ddl.js';
import { canonicalBatchOp } from '../../protocol/hmac.js';

// ── Helpers ─────────────────────────────────────────────────────────

/**
 * Build a `ReplScope` for the given database, optionally narrowed to a
 * repository and/or table. `repo` / `table` are OMITTED from the wire object
 * when unset (mirrors `skip_serializing_if = "Option::is_none"` — the builder
 * never emits `null`/`undefined`, it simply omits the key).
 *
 *   replScope('app')                       → { db: 'app' }
 *   replScope('app', { repo: 'main' })     → { db: 'app', repo: 'main' }
 *   replScope('app', { repo: 'main', table: 'users' })
 *                                          → { db: 'app', repo: 'main', table: 'users' }
 */
export function replScope(
  db: string,
  opts?: { repo?: string; table?: string },
): ReplScope {
  const scope: ReplScope = { db };
  if (opts?.repo !== undefined) scope.repo = opts.repo;
  if (opts?.table !== undefined) scope.table = opts.table;
  return scope;
}

/**
 * Build a `ReplStream` — the atomic `(scope, direction, mode)` replication
 * policy rule. `direction` / `mode` are ALWAYS present on the wire
 * (`#[serde(default)]` with NO skip — defaults `"pull"` / `"read_only"`).
 */
export function replStream(
  scope: ReplScope,
  direction: ReplDirection = 'pull',
  mode: ReplMode = 'read_only',
): ReplStream {
  return { scope, direction, mode };
}

// ── Profile ops ─────────────────────────────────────────────────────

/**
 * Create a named replication-profile template bundling a set of stream rules.
 * It does not replace: under a taken name the server refuses other streams.
 * Wire shape: `{ create_replication_profile: name, streams: [...] }`.
 */
export function replicationProfile(
  name: string,
  streams: ReplStream[],
): CreateReplicationProfileOp {
  return {
    create_replication_profile: name,
    streams,
  };
}

/** Drop a named replication profile (HMAC-gated). */
export function dropReplicationProfile(signer: HmacSigner, name: string): DropReplicationProfileOp {
  const unsigned = { drop_replication_profile: name };
  return { ...unsigned, hmac: signer.hmacTagHex(canonicalBatchOp('', unsigned)) };
}

// ── Publication ops ─────────────────────────────────────────────────

/**
 * Declare a publication — the `ReplScope`s a leader advertises. It gives and
 * limits no access. It does not replace: under a taken name the server refuses
 * other scopes. Wire shape: `{ create_publication: name, scopes: [...] }`.
 */
export function publication(
  name: string,
  scopes: ReplScope[],
): CreatePublicationOp {
  return {
    create_publication: name,
    scopes,
  };
}

/** Drop a publication (HMAC-gated). */
export function dropPublication(signer: HmacSigner, name: string): DropPublicationOp {
  const unsigned = { drop_publication: name };
  return { ...unsigned, hmac: signer.hmacTagHex(canonicalBatchOp('', unsigned)) };
}

// ── Subscription ops ────────────────────────────────────────────────

/**
 * Subscribe this node to a remote publication, bound to a local replication
 * profile. `paused` starts it stopped.
 * Wire shape: `{ create_subscription, upstream, publication, profile, paused? }`.
 */
export function subscription(
  name: string,
  opts: { upstream: string; publication: string; profile: string; paused?: boolean },
): CreateSubscriptionOp {
  const op: CreateSubscriptionOp = {
    create_subscription: name,
    upstream: opts.upstream,
    publication: opts.publication,
    profile: opts.profile,
  };
  if (opts.paused) op.paused = true;
  return op;
}

/**
 * Drop a subscription (HMAC-gated). `options.confirmQuarantine` releases the
 * quarantine held for this subscription (the destination keeps its possibly
 * stale data as ordinary data); only `true` is sent on the wire.
 */
export function dropSubscription(
  signer: HmacSigner,
  name: string,
  options?: { confirmQuarantine?: boolean },
): DropSubscriptionOp {
  const unsigned: { drop_subscription: string; confirm_quarantine?: boolean } = {
    drop_subscription: name,
  };
  if (options?.confirmQuarantine === true) unsigned.confirm_quarantine = true;
  return { ...unsigned, hmac: signer.hmacTagHex(canonicalBatchOp('', unsigned)) };
}

/**
 * Alter an existing subscription: pause, resume, or rebind to a different
 * profile. Wire shape: `{ alter_subscription: name, action: SubAction }`.
 *
 * `action` mirrors the externally-tagged `SubAction` enum:
 *   - `'pause'`                                  → `"pause"`
 *   - `'resume'`                                 → `"resume"`
 *   - `{ set_profile: 'cluster2' }`              → `{ "set_profile": "cluster2" }`
 */
export function alterSubscription(
  name: string,
  action: SubAction,
): AlterSubscriptionOp {
  return {
    alter_subscription: name,
    action,
  };
}

// ── Read-only introspection ops (presence-only boolean flags) ───────

/** List all publications defined on this node. Wire shape: `{ list_publications: true }`. */
export function listPublications(): ListPublicationsOp {
  return { list_publications: true };
}

/** List all subscriptions defined on this node. Wire shape: `{ list_subscriptions: true }`. */
export function listSubscriptions(): ListSubscriptionsOp {
  return { list_subscriptions: true };
}

/** Inspect the runtime replication status. Wire shape: `{ replication_status: true }`. */
export function replicationStatus(): ReplicationStatusOp {
  return { replication_status: true };
}

// ── Journal holds (superuser) ───────────────────────────────────────

export function listJournalHolds(repo: string): ListJournalHoldsOp {
  return { list_journal_holds: repo };
}

export function cancelJournalHold(repo: string, id: string): CancelJournalHoldOp {
  return { cancel_journal_hold: id, repo };
}

// ── Pull requests (`client.repl`, replicator or superuser) ──────────

/** Replication protocol version this client speaks. */
export const REPL_PROTO_VERSION = 1;

/** Handshake: learn the leader's epoch and replicable repositories. */
export function replHello(
  nodeId: string,
  opts?: { protoVer?: number; capabilities?: string[] },
): ReplHelloRequest {
  const req: ReplHelloRequest = { variant: 'hello', proto_ver: opts?.protoVer ?? REPL_PROTO_VERSION, node_id: nodeId };
  if (opts?.capabilities !== undefined) req.capabilities = opts.capabilities;
  return req;
}

/** Pull changelog events of one repository from `fromVersion` (inclusive). */
export function replPull(opts: {
  db: string;
  repo: string;
  fromVersion: number | bigint;
  limit: number;
  waitMs?: number;
  capabilities?: string[];
}): ReplPullRequest {
  const req: ReplPullRequest = {
    variant: 'pull',
    db: opts.db,
    repo: opts.repo,
    from_version: opts.fromVersion,
    limit: opts.limit,
  };
  if (opts.waitMs !== undefined) req.wait_ms = opts.waitMs;
  if (opts.capabilities !== undefined) req.capabilities = opts.capabilities;
  return req;
}

// ── Aggregate namespace ─────────────────────────────────────────────

/** Aggregate namespace — every replication constructor in one object. */
export const replication = {
  replScope,
  replStream,
  replicationProfile,
  dropReplicationProfile,
  publication,
  dropPublication,
  subscription,
  dropSubscription,
  alterSubscription,
  listPublications,
  listSubscriptions,
  replicationStatus,
  listJournalHolds,
  cancelJournalHold,
  replHello,
  replPull,
};
