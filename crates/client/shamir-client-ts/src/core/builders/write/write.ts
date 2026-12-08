/**
 * Write-operation builders — the CODE that constructs the wire shapes
 * declared in `../types/write.ts`. Mirrors
 * `crates/query/shamir-query-types/src/write/types.rs`.
 *
 * Provides ergonomic constructors:
 *   - `insert(table, values, opts?)` → FluentInsertOp (InsertOp plus the
 *     optional `.onConflictSelect(target)` chain)
 *   - `update(table, opts?)` → UpdateBuilder (fluent `.where()`, `.set()`,
 *     `.returning()`, `.build()`)
 *   - `upsert(table, key, value, opts?)` → SetOp
 *   - `del(table, where, opts?)` → DeleteOp  (exported as `del` since
 *     `delete` is a reserved word)
 *
 * PLATFORM-AGNOSTIC.
 */

import type { Filter } from '../../types/read/filter.js';
import type {
  TableRefWire,
  WireValue,
  WriteValue,
  UpdateReturnMode,
  UpdateSelect,
  DeleteSelect,
  InsertSelect,
  InsertOnConflict,
  InsertOp,
  UpdateOp,
  SetOp,
  DeleteOp,
} from '../../types/write/write.js';

/** Build a TableRef wire value: bare string for default repo, else tuple. */
function tableRef(repo: string | undefined, table: string): TableRefWire {
  return !repo || repo === 'main' ? table : [repo, table];
}

// ── CAS version guard ────────────────────────────────────────────────

/**
 * Validate a caller-supplied CAS version before it is placed on an
 * `expected_version` wire field. A `bigint` passes straight through
 * unchecked (it has no IEEE-754 precision concern). A `number` is checked
 * with `Number.isSafeInteger`: a version above `2^53` would silently round
 * under double precision, corrupting CAS semantics — the caller almost
 * certainly meant to pass the `bigint` they got back from a decoded
 * response (see `QueryResult.versions`, `types/batch.ts`) instead of
 * narrowing it via `Number(...)`.
 */
export function assertSafeVersion(
  version: number | bigint,
  context: string,
): void {
  if (typeof version === 'number' && !Number.isSafeInteger(version)) {
    throw new TypeError(
      `${context}: version ${version} is not a safe integer — values above ` +
        '2^53 silently round under IEEE-754 double precision, which would ' +
        'corrupt CAS semantics. Pass the bigint you read back from ' +
        '`QueryResult.versions` instead of narrowing it with Number(...).',
    );
  }
}

// ── insert ───────────────────────────────────────────────────────────

/** Fluent insert op: an `InsertOp` plus the `.onConflictSelect(...)` chain. */
export interface FluentInsertOp extends InsertOp {
  /**
   * Get-or-create mode (task #2197). Marks the insert with
   * `{ on_conflict: { target, action: "select" } }` on the wire.
   *
   * `target` must be EXACTLY the field set of a unique index (or a unique
   * schema field) of the table, and every record must carry the target
   * fields. A record whose target already exists returns the EXISTING row
   * and writes nothing; otherwise the record inserts as by a plain insert.
   * Duplicate target values inside one op resolve to the first record's
   * row; `affected` counts only inserted rows; returned rows keep input
   * order. In implicit (non-interactive) execution a concurrent insert of
   * the same new target is closed by a bounded server-side retry (every
   * caller gets the same id); inside an explicit interactive transaction a
   * concurrent winner fails the commit with `unique_violation`.
   *
   * The op stays on the `values` channel — an `on_conflict` insert with
   * `records_idmsgpack` is rejected.
   *
   * Throws `TypeError` (the builder's argument-validation convention, see
   * {@link assertSafeVersion}) for an empty target or duplicate target
   * names.
   */
  onConflictSelect(target: string[]): FluentInsertOp;
}

/**
 * Attach the `.onConflictSelect` chain link to a built `InsertOp` as a
 * NON-enumerable own property, so the op's serialised shape (Object.keys,
 * `toEqual`, msgpack encoding) stays byte-identical to today's until the
 * method actually runs.
 */
function fluent(op: InsertOp): FluentInsertOp {
  Object.defineProperty(op, 'onConflictSelect', {
    value: (target: string[]): FluentInsertOp => {
      if (!Array.isArray(target) || target.length === 0) {
        throw new TypeError(
          'insert.onConflictSelect: target must be a non-empty string[] ' +
            '— exactly the field set of a unique index or unique schema field',
        );
      }
      const seen = new Set<string>();
      for (const field of target) {
        if (typeof field !== 'string' || field.length === 0) {
          throw new TypeError(
            'insert.onConflictSelect: target fields must be non-empty strings',
          );
        }
        if (seen.has(field)) {
          throw new TypeError(
            `insert.onConflictSelect: duplicate target field '${field}'`,
          );
        }
        seen.add(field);
      }
      const onConflict: InsertOnConflict = {
        target: [...target],
        action: 'select',
      };
      op.on_conflict = onConflict;
      return op as FluentInsertOp;
    },
    enumerable: false,
    writable: true,
    configurable: true,
  });
  return op as FluentInsertOp;
}

/**
 * Build an `InsertOp`. Accepts a single record or an array; normalises to
 * an array internally.
 *
 * Each record is a `WriteValue` — plain literals OR computed expressions
 * (`filter.fn('NOW')`, `filter.ref('price')`, …) produced by the `filter.*`
 * constructors. This mirrors Rust `write::Doc::set(key, impl Into<FilterValue>)`.
 *
 * `opts.returningFields`, when provided, emits an `InsertSelect` projection
 * on the wire so each returned row carries only the named fields. Mirror of
 * `UpdateBuilder.returning(..., fields)` / `DeleteBuilder.returning(fields)`.
 *
 * The returned op is a `FluentInsertOp`: `.onConflictSelect(['name'])`
 * opts the op into get-or-create mode (wire field `on_conflict`); without
 * the call the op is exactly today's shape, byte-for-byte.
 */
export function insert(
  table: string,
  values: WriteValue | WriteValue[],
  opts?: { repo?: string; returningFields?: string[] },
): FluentInsertOp {
  const rows = (Array.isArray(values) ? values : [values]) as WireValue[];
  const op: InsertOp = { insert_into: tableRef(opts?.repo, table), values: rows };
  if (opts?.returningFields !== undefined) {
    op.select = { fields: opts.returningFields };
  }
  return fluent(op);
}

// ── update (fluent builder) ──────────────────────────────────────────

/** Fluent builder for an `UpdateOp`. */
export class UpdateBuilder {
  private readonly tableRef: TableRefWire;
  private whereFilter: Filter | null = null;
  private setValue: WireValue | null = null;
  private selectValue: UpdateSelect | null = null;
  private expectedVersionValue: number | bigint | null = null;

  /** @internal Use `update()` to create an instance. */
  static create(tableRef: TableRefWire): UpdateBuilder {
    return new UpdateBuilder(tableRef);
  }

  private constructor(tableRef: TableRefWire) {
    this.tableRef = tableRef;
  }

  /** Set the WHERE filter (replaces any previous one). */
  where(filter: Filter): this {
    this.whereFilter = filter;
    return this;
  }

  /**
   * Set the fields to update. The record may mix plain literals and computed
   * expressions (`filter.fn('NOW')`, `filter.ref('subtotal')`, …) — mirrors
   * Rust `Doc::set`. Required before `.build()`.
   */
  set(obj: WriteValue): this {
    this.setValue = obj as WireValue;
    return this;
  }

  /**
   * Configure returning mode. When called, `select` is emitted on the wire
   * with `return_mode` always present (serde default = "changed").
   * `fields` is omitted unless provided.
   */
  returning(mode?: UpdateReturnMode, fields?: string[]): this {
    const select: UpdateSelect = {
      return_mode: mode ?? 'changed',
    };
    if (fields !== undefined) select.fields = fields;
    this.selectValue = select;
    return this;
  }

  /**
   * Set the optimistic-concurrency (CAS) version guard (FG-2). When set, the
   * server rejects the update with `version_conflict` unless every matched row
   * is currently at exactly this version. The version comes from
   * `QueryResult.versions` (read-side `.withVersion()`).
   *
   * Accepts both `number` and `bigint` — `QueryResult.versions` may hand back
   * a `bigint` for a version outside the safe-integer range (`framing.ts`'s
   * decoder, `useBigInt64: true`). A `bigint` passes straight through
   * unmodified: the encoder's `promoteWideInts` already emits any `bigint`
   * as a genuine msgpack uint64/int64, so no conversion is needed here. A
   * plain `number` is validated with `Number.isSafeInteger` — see
   * {@link assertSafeVersion}.
   */
  expectedVersion(version: number | bigint): this {
    assertSafeVersion(version, 'UpdateBuilder.expectedVersion');
    this.expectedVersionValue = version;
    return this;
  }

  /** Assemble the wire `UpdateOp`. Throws if `.set()` was never called. */
  build(): UpdateOp {
    if (this.setValue === null) {
      throw new Error('update builder requires .set() before .build()');
    }
    const op: UpdateOp = {
      update: this.tableRef,
      set: this.setValue,
    };
    if (this.whereFilter !== null) op.where = this.whereFilter;
    if (this.selectValue !== null) op.select = this.selectValue;
    if (this.expectedVersionValue !== null)
      op.expected_version = this.expectedVersionValue;
    return op;
  }
}

/**
 * Start building an UPDATE operation. Returns a fluent `UpdateBuilder`.
 * Call `.where()`, `.set()`, `.returning()`, then `.build()`.
 */
export function update(
  table: string,
  opts?: { repo?: string },
): UpdateBuilder {
  return UpdateBuilder.create(tableRef(opts?.repo, table));
}

// ── upsert (set) ─────────────────────────────────────────────────────

/**
 * Build a `SetOp` (upsert by key). Both `key` and `value` accept `WriteValue` —
 * plain literals OR computed expressions (`filter.fn(...)`, `filter.queryRef(...)`,
 * …) — mirroring Rust `Doc::set`.
 */
export function upsert(
  table: string,
  key: WriteValue,
  value: WriteValue,
  opts?: { repo?: string },
): SetOp {
  return { set: tableRef(opts?.repo, table), key: key as WireValue, value: value as WireValue };
}

// ── delete ───────────────────────────────────────────────────────────

/**
 * Build a `DeleteOp`. Exported as `del` since `delete` is a reserved word
 * in JavaScript. `where` is required (no skip on the wire).
 *
 * `opts.returning` (boolean) or `opts.returningFields` (string[]) opts in
 * to RETURNING — emitted as a `DeleteSelect` on the wire. When
 * `returningFields` is given, each returned row is restricted to the named
 * fields; `returning: true` alone returns all fields. Mirror of
 * `UpdateBuilder.returning(mode, fields)`.
 */
export function del(
  table: string,
  where: Filter,
  opts?: {
    repo?: string;
    returning?: boolean;
    returningFields?: string[];
    expectedVersion?: number | bigint;
  },
): DeleteOp {
  const op: DeleteOp = { delete_from: tableRef(opts?.repo, table), where };
  if (opts?.returningFields !== undefined) {
    op.select = { fields: opts.returningFields };
  } else if (opts?.returning) {
    op.select = {};
  }
  if (opts?.expectedVersion !== undefined) {
    assertSafeVersion(opts.expectedVersion, 'del(opts.expectedVersion)');
    op.expected_version = opts.expectedVersion;
  }
  return op;
}

/** Aggregate namespace — every write constructor in one object. */
export const write = { insert, update, upsert, del };
