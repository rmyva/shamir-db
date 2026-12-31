/**
 * DDL (admin) operation wire types — type-only mirror of
 * `crates/query/shamir-query-types/src/admin/types.rs`.
 *
 * Pure type declarations; the constructor/builder code that assembles these
 * shapes lives in `../../builders/ddl.ts`.
 *
 * Serde notes encoded here (so the builder emits the exact wire shape):
 *   - fields with `skip_serializing_if` are OPTIONAL (`?`) here — the builder
 *     omits them at their default;
 *   - fields with only `#[serde(default)]` (no skip) are ALWAYS present on
 *     the wire (e.g. `unique`, `sorted`, `replace`, `repo` with `default_repo`);
 *   - `repo` with `#[serde(default = "default_repo")]` and NO skip is ALWAYS
 *     present (emits "main" when unset).
 *
 * PLATFORM-AGNOSTIC.
 */

import type { MigrationFloat } from '../../builders/admin/schema-migration/model/float.js';
import type { DataValue, WriteValue } from '../write/write.js';

export type WalCommit = 'buffered' | 'synced';
export type WalRetentionExceeded = 'refuse_writes' | 'declare_gap';
/** `completed_reseed` (S5c-X PR8) serves `min(confirmed, W)` with epoch-bump fencing after an unclean restart (safe convergence, not lossless); `durable` stays the default. */
export type ReplicationServe = 'durable' | 'completed_reseed';
/**
 * Sparse durability override; accepts positive safe numbers, bigint, or canonical decimal strings.
 */
export type U64Decimal = string;
export interface DurabilityOverride {
  wal_commit?: WalCommit;
  wal_retention_max_bytes?: number | bigint | U64Decimal;
  on_wal_retention_exceeded?: WalRetentionExceeded;
  replication_serve?: ReplicationServe;
  /** Changefeed journal events older than this are cut (default 7 days). */
  changelog_retention_max_age_secs?: number | bigint | U64Decimal;
  /** Hard size limit of the changefeed journal (default 1 GiB). */
  changelog_retention_max_bytes?: number | bigint | U64Decimal;
}
/** What the builders hand to the encoder: every limit is an exact bigint. */
export interface NormalizedDurabilityOverride
  extends Omit<
    DurabilityOverride,
    'wal_retention_max_bytes' | 'changelog_retention_max_age_secs' | 'changelog_retention_max_bytes'
  > {
  wal_retention_max_bytes?: bigint;
  changelog_retention_max_age_secs?: bigint;
  changelog_retention_max_bytes?: bigint;
}
/** Effective durability as the server reports it; every limit is an exact bigint. */
export interface EffectiveDurability {
  wal_commit: WalCommit;
  wal_retention_max_bytes: bigint;
  on_wal_retention_exceeded: WalRetentionExceeded;
  replication_serve: ReplicationServe;
  changelog_retention_max_age_secs?: bigint;
  changelog_retention_max_bytes?: bigint;
}
export interface DescribeRepoResponse {
  describe_repo: string;
  repo: string;
  engine: string;
  path: string | null;
  durability: EffectiveDurability;
  durability_override: DurabilityOverride | null;
}

// ── Schema DTO types ────────────────────────────────────────────────

/**
 * Numeric bound for `min` / `max` constraints on the wire.
 * Mirrors `NumDto` in `schema_ops.rs` — `#[serde(untagged)]`. A whole number
 * is an integer; `float(5)` is the float.
 */
export type NumDto = number | MigrationFloat;

/**
 * Cross-field comparison descriptor (wire form).
 * Mirrors `CompareDto` in `schema_ops.rs`.
 */
export interface CompareDto {
  /** The other field path (flat string segments, NOT interned). */
  other: string[];
  /** Comparison operator: `"<"` / `"<="` / `"=="` / `"!="` / `">="` / `">"`. */
  op: string;
}

/**
 * Constraint fields carried alongside a `FieldRuleDto`.
 * All fields are optional; absent = unconstrained.
 * Mirrors `ConstraintsDto` in `schema_ops.rs` — all `skip_serializing_if`.
 */
/**
 * Foreign-key ON DELETE action (`FkAction`, `rename_all = "snake_case"`).
 * The serde default is `no_action` (backward-compat for persisted schemas);
 * the *builder* default for new FKs is `restrict`.
 */
export type FkAction = 'no_action' | 'restrict' | 'cascade' | 'set_null';

/**
 * Foreign-key reference descriptor (wire form).
 * Mirrors `ForeignKeyDto` in `schema_ops.rs`.
 * `on_delete` / `on_update` are
 * `#[serde(default, skip_serializing_if = "FkAction::is_no_action")]` — they
 * are omitted from the wire when `no_action`; the builder always sets
 * `on_delete` to a non-default value (default `restrict`), while `on_update`
 * defaults to `no_action` (additive — existing FK callers keep current
 * behavior).
 */
export interface ForeignKeyDto {
  /** The parent table name (flat, same repo). */
  ref_table: string;
  /** The field in the parent table that must contain the referenced value. */
  ref_field: string;
  /** ON DELETE action; omitted from wire when `no_action`. */
  on_delete?: FkAction;
  /** ON UPDATE action (Phase ②.2a — surface only); omitted when `no_action`. */
  on_update?: FkAction;
}

export interface ConstraintsDto {
  required?: boolean;
  nullable?: boolean;
  unsigned?: boolean;
  min?: NumDto;
  max?: NumDto;
  len?: number;
  max_len?: number;
  min_len?: number;
  one_of?: DataValue[];
  /**
   * ③.2c — default value (literal or expression) stamped on INSERT for an
   * absent field (extends Phase ②.4b literal-only to expression).
   *
   * Literal `WriteValue` forms (null/bool/number/string/array/object) route
   * through the fast `apply_defaults` path (②.4c behaviour is unchanged).
   * Expression `ComputedExpr` forms (`$fn` / `$ref` / etc.) route through
   * `apply_transforms` → `eval_write_value` → `builtin_scalars()` at
   * admission-time.  User-registered scalars are NOT available here (same
   * boundary as inline `$fn` write-field expressions).
   */
  default?: WriteValue;
  array_of?: string;
  /** Phase B — scalar-bridge: registered scalar name used as a predicate. */
  scalar?: string;
  /** Phase B — named format check: `"email"` / `"url"` / `"uuid"` / `"date"`. */
  format?: string;
  /** Phase B — cross-field comparison against another path. */
  compare?: CompareDto;
  /** Phase C2 — forward-only foreign-key reference. */
  foreign_key?: ForeignKeyDto;
  /** Phase C3 — unique constraint. */
  unique?: boolean;
  /**
   * ③.2d — server-stamping: stamp the server wall-clock nanoseconds onto
   * this field on **every** write (INSERT and UPDATE). The server clock is
   * always authoritative — any caller-supplied value is overwritten.
   *
   * Typical usage: `updated_at` field. Omitted from the wire when `false`
   * (mirrors `#[serde(default, skip_serializing_if = "is_false")]`).
   */
  auto_now?: boolean;
  /**
   * ③.2d — server-stamping: stamp the server wall-clock nanoseconds onto
   * this field on **INSERT** only, and only when the field is absent.
   * An explicitly-supplied value (including explicit `null`) is preserved.
   *
   * Typical usage: `created_at` field. Omitted from the wire when `false`.
   */
  auto_now_add?: boolean;
}

/**
 * A single field-rule as it travels over the wire (DDL payload).
 * Mirrors `FieldRuleDto` in `schema_ops.rs`.
 * `constraints` is `#[serde(flatten)]` — so on the wire the constraint
 * keys sit at the same level as `path` and `type`.
 */
export type FieldRuleDto = {
  path: string[];
  type: string;
} & ConstraintsDto;

// ── Schema DDL ops ──────────────────────────────────────────────────

/** Whole-replace a table's declarative schema. */
export interface SetTableSchemaOp {
  set_table_schema: string;
  repo: string;
  schema: FieldRuleDto[];
  /** Schema-revision CAS guard — same `u64` wire shape and precision
   * concern as `UpdateOp.expected_version` (see `types/write.ts`): a
   * `number | bigint` here lets a `bigint` schema version round-trip
   * without narrowing. */
  expected_version?: number | bigint;
}

/** Add (or replace by path) a single rule in a table's schema. */
export interface AddSchemaRuleOp {
  add_schema_rule: string;
  repo: string;
  rule: FieldRuleDto;
}

/** Remove a rule from a table's schema by path. */
export interface RemoveSchemaRuleOp {
  remove_schema_rule: string;
  repo: string;
  path: string[];
}

/** Read a table's declarative schema (introspection). */
export interface GetTableSchemaOp {
  get_table_schema: string;
  repo: string;
}

/** Describe a table — full introspection in one response. */
export interface DescribeTableOp {
  describe_table: string;
  repo: string;
}

// ── HMAC signer ─────────────────────────────────────────────────────

/**
 * Structural type for an HMAC-signing capability. The builder calls
 * `hmacTagHex(canonicalBytes)` and attaches the returned hex string as
 * the `hmac` field on destructive ops.
 */
export type HmacSigner = {
  hmacTagHex(canonical: Uint8Array): string;
};

// ── Sub-DTOs ────────────────────────────────────────────────────────

/**
 * Per-table history retention (admin/types.rs `Retention`).
 * All-optional (skip-if-none). `max_count: 0` → CurrentOnly.
 */
export interface Retention {
  max_age_secs?: number | bigint;
  max_count?: number | bigint;
  min_count?: number | bigint;
}

/**
 * Full per-table buffer config (admin/types.rs `BufferConfigDto`).
 * `ttl_ms` is skip-if-none; the rest are required. Members 3/4 are reserved
 * (the removed inert `flush_*` write-back knobs): the server loads the DTO
 * with `deny_unknown_fields`, so a frame or config file carrying them is
 * refused naming the member.
 *
 * `max_bytes`, `max_entries` and `ttl_ms` size and age the read cache of the
 * records and of the table's service store; they apply under the server-wide
 * `read_cache.max_bytes` ceiling. No write is delayed. A table whose
 * repository has no buffer (`in_memory`, `hybrid`, or one recorded as
 * `fjall_raw`) refuses every change with `buffer_config_no_effect`.
 */
export interface BufferConfigDto {
  max_bytes: number;
  max_entries: number;
  ttl_ms?: number;
}

/**
 * Partial-update payload for `alter_buffer_config`
 * (admin/types.rs `BufferConfigPatch`).
 * `ttl_ms` uses double-option semantics:
 *   * absent → no change,
 *   * null → clear TTL,
 *   * number → set TTL to that many ms.
 */
export interface BufferConfigPatch {
  max_bytes?: number;
  max_entries?: number;
  ttl_ms?: number | null;
}

/**
 * Imperative history purge scope (admin/types.rs `PurgeScope`).
 * `rename_all = "snake_case"`, externally tagged.
 */
export type PurgeScope =
  | { older_than: { timestamp: number | bigint } }
  | { older_than_age: { age_secs: number | bigint } };

/**
 * Write-operation kind for validator binding (admin/types.rs `WriteOp`).
 * `rename_all = "lowercase"`: `"insert" | "update" | "upsert" | "delete"`.
 */
export type WriteOpKind = 'insert' | 'update' | 'upsert' | 'delete';

// ── Non-HMAC DDL ops ────────────────────────────────────────────────

export interface CreateDbOp {
  create_db: string;
  if_not_exists?: true;
}

export interface CreateRepoOp {
  create_repo: string;
  durability?: NormalizedDurabilityOverride;
  engine?: string;
  path?: string;
  tables?: string[];
  if_not_exists?: true;
}

export interface AlterRepoOp {
  alter_repo: string;
  durability?: NormalizedDurabilityOverride;
}

export interface DescribeRepoOp {
  describe_repo: string;
}

export interface CreateTableOp {
  create_table: string;
  repo: string;
  if_not_exists?: true;
  retention?: Retention;
  schema?: FieldRuleDto[];
}

export interface CreateIndexOp {
  create_index: string;
  table: string;
  fields: string[][];
  unique: boolean;
  sorted: boolean;
  repo: string;
  index_type?: string;
  fts_tokenizer?: string;
  fts_language?: string;
  functional_op?: string;
  functional_args?: DataValue[];
  vector_dim?: number;
  vector_metric?: string;
  /**
   * V5.2 #411 — vector quantization method. `"sq8"` → SQ8 scalar quantization
   * (deferred fit at 256 vectors, then a u8-code HNSW graph with
   * dequant-rescore). Omitted / unrecognised → unquantized f32 HNSW path,
   * bit-for-bit identical to pre-#411.
   *
   * Mirrors Rust `CreateIndexOp::vector_quantization: Option<String>`
   * (`#[serde(default, skip_serializing_if = "Option::is_none")]`) — absent
   * from the wire when unset (back-compat).
   */
  vector_quantization?: string;
  include?: string[][];
  if_not_exists?: true;
}

export interface SetBufferConfigOp {
  set_buffer_config: string;
  repo: string;
  config: BufferConfigDto;
}

export interface GetBufferConfigOp {
  get_buffer_config: string;
  repo: string;
}

export interface AlterBufferConfigOp {
  alter_buffer_config: string;
  repo: string;
  patch: BufferConfigPatch;
}

/**
 * Source language of a stored function/validator.
 *
 * `source`-based creation REQUIRES `lang: 'shamir'` (the only accepted
 * value); `lang: 'rust'` is refused at the caller — build with
 * `cargo build --target wasm32-unknown-unknown --release` and upload the
 * `wasm` module instead. `lang` stays OPTIONAL only for `wasm`.
 */
export type FunctionLang = 'wasm' | 'rust' | 'shamir';
export type FunctionOptimize = 'auto' | 'now' | 'never';

export interface CreateFunctionOp {
  create_function: string;
  source?: string;
  wasm?: string;
  /**
   * Source language. REQUIRED (and must be `'shamir'`) whenever `source`
   * is set; optional (must be `'wasm'` when present) for `wasm` modules.
   */
  lang?: FunctionLang;
  /** Optimization policy (absent → `"auto"`). */
  optimize?: FunctionOptimize;
  replace: boolean;
  /**
   * `"public"` or `"private"` (absent → `"private"`, the default).
   * No HMAC required for this field.
   */
  visibility?: string;
  /**
   * `"invoker"` or `"definer"` (absent → `"invoker"`, the default).
   * Setting `"definer"` requires an `hmac` tag.
   */
  security?: string;
  /**
   * OS-seeded env-var secret grants. Non-empty requires an `hmac` tag
   * AND server-side `Manage(Root)` authorization.
   */
  secret_grants?: string[];
  net_grants?: string[];
  /** Hex-encoded HMAC-SHA256 tag for gated function creation. */
  hmac?: string;
}

export interface DropFunctionOp {
  drop_function: string;
  if_exists?: boolean;
  hmac?: string;
}

export interface RenameFunctionOp {
  rename_function: string;
  to: string;
}

export interface DescribeFunctionOp {
  describe_function: string;
}

export interface ExportFunctionOp {
  export_function: string;
}

export interface CheckFunctionOp {
  check_function: {
    /**
     * Source language. REQUIRED (and must be `'shamir'`) whenever `source`
     * is set; optional (must be `'wasm'` when present) for `wasm` modules.
     */
    lang?: FunctionLang;
    /** Base64-encoded wasm module. */
    wasm?: string;
    source?: string;
    optimize?: FunctionOptimize;
  };
}

export interface AlterFunctionOp {
  alter_function: string;
  optimize: FunctionOptimize;
}

/** Tiering state of a function (null in the record when not tiered). */
export interface FunctionTierInfo {
  tier: 'fast' | 'optimized';
  mode: string;
  calls_observed: number;
  upgrade_state: 'idle' | 'scheduled' | 'failed' | 'done' | 'exhausted';
}

export type FunctionState =
  | { kind: 'loaded' }
  | { kind: 'unloadable'; reason: string }
  | { kind: 'corrupt'; expected: string; actual: string };

/** Result record of `describe_function`. */
export interface DescribeFunctionRecord {
  name: string;
  lang: FunctionLang;
  /** Version of the `shamir` language the stored source was compiled with;
   * the field is absent (undefined) for rows written before the version was
   * recorded and for non-shamir artifacts; null is explicit nil. */
  lang_version?: number | null;
  origin: string | null;
  abi: number | null;
  hash: string | null;
  size: number | null;
  optimize: FunctionOptimize;
  tier: FunctionTierInfo | null;
  state: FunctionState;
}

/** Result record of `export_function`. */
export interface ExportFunctionRecord {
  /** Base64-encoded wasm module. */
  wasm: string;
  source: string | null;
  /** 32-char lowercase hex. */
  hash: string;
}

/** Result record of a successful `check_function`. */
export interface CheckFunctionRecord {
  ok: true;
  size: number;
  abi: number;
  origin: string | null;
  /** 32-char lowercase hex. */
  hash: string;
  functions: number;
  imports: number;
  exports: number;
}

export interface CreateValidatorOp {
  create_validator: string;
  /** Source language; required (`'shamir'`) with `source`. */
  lang?: FunctionLang;
  source?: string;
  wasm?: string;
  replace: boolean;
  hmac?: string;
}

export interface DropValidatorOp {
  drop_validator: string;
  if_exists?: boolean;
  hmac?: string;
}

export interface RenameValidatorOp {
  rename_validator: string;
  to: string;
}

export interface BindValidatorOp {
  bind_validator: string;
  db: string;
  repo: string;
  table: string;
  ops: WriteOpKind[];
  priority: number;
}

export interface UnbindValidatorOp {
  unbind_validator: string;
  db: string;
  repo: string;
  table: string;
}

export interface ListValidatorsOp {
  list_validators: string;
  db: string;
  repo: string;
}

export interface CreateFunctionFolderOp {
  create_function_folder: string[];
}

export interface RenameFunctionFolderOp {
  rename_function_folder: string[];
  to: string[];
}

/** Change a live table's history-retention policy (HMAC-gated). */
export interface SetRetentionOp {
  set_retention: string;
  repo: string;
  retention: Retention;
  hmac?: string;
}

/** Imperative history purge for a table (HMAC-gated) — irreversible
 * audit-trail loss. */
export interface PurgeHistoryOp {
  purge_history: string;
  repo: string;
  scope: PurgeScope;
  hmac?: string;
}

export interface ChangesSinceOp {
  /** u64 cursor; `bigint` for values above 2^53 (MessagePack keeps it lossless). */
  changes_since: number | bigint;
  repo: string;
  limit?: number;
  /** Name each change's table incarnation (older servers refuse the member). */
  incarnations?: boolean;
}

/**
 * Dump a repo's interner dictionary (id → name). Wire form:
 *   `{ interner_dump: "main" }` or `{ interner_dump: "main", since: 12 }`.
 * `interner_dump` has `#[serde(default = "default_repo")]` and NO skip —
 * it is ALWAYS present (emits "main" when unset). `since` is
 * `#[serde(default, skip_serializing_if = "Option::is_none")]` — omitted
 * when absent (delta-refresh cursor: only entries with id > `since`).
 */
export interface InternerDumpOp {
  interner_dump: string;
  since?: number;
  /** Dictionary incarnation (16 bytes) the caller's cache belongs to. */
  incarnation?: Uint8Array;
}

/**
 * Register field NAMES in a repo's interner, returning the (name → id)
 * mapping. Idempotent. Wire form:
 *   `{ interner_touch: "main", names: ["age","name"] }`.
 * `interner_touch` has `#[serde(default = "default_repo")]` and NO skip —
 * it is ALWAYS present. `names` is always required (never skipped).
 */
export interface InternerTouchOp {
  interner_touch: string;
  names: string[];
  /** Dictionary incarnation (16 bytes); the server requires it. */
  incarnation?: Uint8Array;
}

// ── List ops (internally tagged: `#[serde(tag = "list")]`) ──────────

export type ListOp =
  | { list: 'databases' }
  | { list: 'repos' }
  | { list: 'tables'; repo: string }
  | { list: 'indexes'; table: string; repo: string }
  | { list: 'users' }
  | { list: 'functions'; folder?: string }
  | { list: 'validators' }
  | { list: 'function_folders'; parent?: string };

// ── HMAC-gated DDL ops ──────────────────────────────────────────────

export interface DropDbOp {
  drop_db: string;
  hmac: string;
  cascade?: true;
  if_exists?: boolean;
}

export interface DropRepoOp {
  drop_repo: string;
  hmac: string;
  cascade?: true;
  if_exists?: boolean;
}

export interface DropTableOp {
  drop_table: string;
  repo: string;
  hmac: string;
  if_exists?: boolean;
  cascade?: true;
}

export interface RenameTableOp {
  rename_table: string;
  to: string;
  repo?: string;
}

export interface RenameRepoOp {
  rename_repo: string;
  to: string;
}

export interface RenameDbOp {
  rename_db: string;
  to: string;
}

export interface RenameIndexOp {
  rename_index: string;
  to: string;
  table: string;
  repo?: string;
  if_exists?: boolean;
  /** Client correlation id (base58 record id), pollable by `getDdlOpStatus`. */
  request_id?: string;
}

export interface DropIndexOp {
  drop_index: string;
  table: string;
  repo: string;
  hmac: string;
  if_exists?: boolean;
  /** Client correlation id (base58 record id), pollable by `getDdlOpStatus`. */
  request_id?: string;
}

// ── Union ───────────────────────────────────────────────────────────

/** Union of all DDL admin operations. */
export type DdlOp =
  | CreateDbOp
  | DropDbOp
  | CreateRepoOp
  | AlterRepoOp
  | DescribeRepoOp
  | DropRepoOp
  | RenameRepoOp
  | RenameDbOp
  | CreateTableOp
  | DropTableOp
  | RenameTableOp
  | SetTableSchemaOp
  | AddSchemaRuleOp
  | RemoveSchemaRuleOp
  | GetTableSchemaOp
  | DescribeTableOp
  | CreateIndexOp
  | DropIndexOp
  | RenameIndexOp
  | SetBufferConfigOp
  | GetBufferConfigOp
  | AlterBufferConfigOp
  | CreateFunctionOp
  | DropFunctionOp
  | RenameFunctionOp
  | DescribeFunctionOp
  | ExportFunctionOp
  | CheckFunctionOp
  | AlterFunctionOp
  | CreateValidatorOp
  | DropValidatorOp
  | RenameValidatorOp
  | BindValidatorOp
  | UnbindValidatorOp
  | ListValidatorsOp
  | CreateFunctionFolderOp
  | RenameFunctionFolderOp
  | SetRetentionOp
  | PurgeHistoryOp
  | ChangesSinceOp
  | InternerDumpOp
  | InternerTouchOp
  | ListOp;
