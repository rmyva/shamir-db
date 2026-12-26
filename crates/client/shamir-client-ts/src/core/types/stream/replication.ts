/**
 * Replication DDL operation wire types — type-only mirror of
 * `crates/query/shamir-query-types/src/admin/types/repl_ops.rs`.
 *
 * Optional scope fields are omitted when unset. Stream direction/mode are
 * always present; SubAction uses externally tagged serde representations.
 */
export interface ReplScope {
  db: string;
  repo?: string;
  table?: string;
}
export type ReplDirection = 'pull' | 'push' | 'both';
export type ReplMode = 'read_only' | 'read_write';
export interface ReplStream {
  scope: ReplScope;
  direction: ReplDirection;
  mode: ReplMode;
}
export type SubAction = 'pause' | 'resume' | { set_profile: string };

export interface CreateReplicationProfileOp {
  create_replication_profile: string;
  streams: ReplStream[];
}
export interface DropReplicationProfileOp {
  drop_replication_profile: string;
  hmac: string;
}
export interface CreatePublicationOp {
  create_publication: string;
  scopes: ReplScope[];
}
export interface DropPublicationOp {
  drop_publication: string;
  hmac: string;
}
export interface CreateSubscriptionOp {
  create_subscription: string;
  upstream: string;
  publication: string;
  profile: string;
  /** Start stopped (omitted = active). */
  paused?: boolean;
}
export interface DropSubscriptionOp {
  drop_subscription: string;
  hmac: string;
  /** Release the quarantine held for this subscription (omitted = false). */
  confirm_quarantine?: boolean;
}
export interface AlterSubscriptionOp {
  alter_subscription: string;
  action: SubAction;
}
export interface ListPublicationsOp { list_publications: true }
export interface ListSubscriptionsOp { list_subscriptions: true }
export interface ReplicationStatusOp { replication_status: true }
/** The journal holds of a repository (superuser). */
export interface ListJournalHoldsOp { list_journal_holds: string }
/** Cancel one journal hold, by the id it is listed with (superuser). */
export interface CancelJournalHoldOp { cancel_journal_hold: string; repo: string }

/** A journal hold: the history a replica's first load still needs. */
export interface JournalHold {
  id: string;
  /** The follower's account; `null`, as the two below, for an export's hold. */
  account: string | null;
  follower_id: string | null;
  node_id: string | null;
  /** First source version the hold keeps. */
  floor: number | bigint;
  expires_in_secs: number | bigint;
}

export type ReplicationOp =
  | CreateReplicationProfileOp
  | DropReplicationProfileOp
  | CreatePublicationOp
  | DropPublicationOp
  | CreateSubscriptionOp
  | DropSubscriptionOp
  | AlterSubscriptionOp
  | ListPublicationsOp
  | ListSubscriptionsOp
  | ReplicationStatusOp
  | ListJournalHoldsOp
  | CancelJournalHoldOp;

// ── replication pull requests (`DbRequest::Repl`) ───────────────────

export interface ReplHelloRequest {
  variant: 'hello';
  proto_ver: number;
  node_id: string;
  capabilities?: string[];
}
export interface ReplPullRequest {
  variant: 'pull';
  db: string;
  repo: string;
  from_version: number | bigint;
  limit: number;
  wait_ms?: number;
  capabilities?: string[];
}
export type ReplRequest = ReplHelloRequest | ReplPullRequest;

export interface ReplTableInfo {
  table: string;
  /** The 16 bytes of the source table's incarnation. */
  incarnation: number[] | Uint8Array;
}

export interface ReplRepoInfo {
  db: string;
  repo: string;
  current_version: number | bigint;
  journal_floor: number | bigint;
  repo_lineage_id?: number[] | Uint8Array | null;
  history_epoch?: number | bigint | null;
  gap_first?: number | bigint | null;
  gap_through?: number | bigint | null;
  schema_digest?: string | null;
  settled_version?: number | bigint | null;
  publications?: CreatePublicationOp[];
  /** Listed before `current_version` was read (absent from older servers). */
  tables?: ReplTableInfo[];
}
export type ReplResponse =
  | { variant: 'hello'; leader_epoch: number | bigint; repos: ReplRepoInfo[] }
  | {
      variant: 'pull';
      leader_epoch: number | bigint;
      /**
       * MessagePack changelog events. Each names the `dictionary` its record
       * values were written under and each change its table `incarnation`
       * (older servers send neither).
       */
      events: Uint8Array;
      current_version: number | bigint;
      [member: string]: unknown;
    }
  | { variant: 'error'; leader_epoch: number | bigint; fault_code: number | bigint };
