/**
 * `Batch` — fluent builder for a {@link BatchRequest}. The CODE that
 * assembles the batch wire object (declared in `../types/batch.ts`).
 * Mirrors `crates/query/shamir-query-types/src/batch/types.rs`.
 *
 * `.build()` returns a plain object matching the server's serde contract.
 * `.execute(client, db)` sends the batch and returns a typed response.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { WireValue } from '../../types/write/write.js';
import type {
  BatchOpInput,
  QueryEntry,
  IsolationLevel,
  DurabilityLevel,
  IndexVisibility,
  BatchLimits,
  BatchRequest,
  BatchResponse,
} from '../../types/write/batch.js';
import type { FilterValue, Filter } from '../../types/read/filter.js';
import type { ReadQuery } from '../../types/read/query.js';
import type {
  CreateCursorRequest,
  FetchNextRequest,
  CancelCursorRequest,
  CursorId,
} from '../../types/read/cursor.js';
import type { ExecCtx } from '../../support/exec-ctx.js';
import { BatchAliasError } from './batch-alias-error.js';
import { soleOpMisuse } from './sole-op.js';
import type { SubscribeSource, SubscribeOpts, SubId } from '../stream/subscribe.js';
import { subscribe, unsubscribeOp } from '../stream/subscribe.js';
import { Handle } from './handle.js';
import {
  createCursor as buildCreateCursor,
  fetchNext as buildFetchNext,
  cancelCursor as buildCancelCursor,
} from '../read/cursor.js';

/** Something that has a `.build()` method returning a `ReadQuery`. */
interface QueryBuildable {
  build(): ReadQuery;
}

/** Something that has a `.build()` method returning a wire op. */
interface Buildable {
  build(): BatchOpInput;
}

/** Default Rust-side limits (batch/types.rs `BatchLimits::default`). */
const DEFAULT_LIMITS: BatchLimits = {
  max_queries: 50,
  max_dependency_depth: 10,
  max_execution_time_secs: 30,
  max_result_size: 10_485_760,
  max_nesting_depth: 4,
  max_iterations: 1000,
};

/**
 * Minimal client interface needed by `.execute()`. `R` is the client's own
 * reply type: another package's client is accepted with its declarations.
 */
interface BatchClient<R> {
  execute(db: string, batch: object): Promise<unknown>;
  executeWithTouch(db: string, batch: object, options?: { signal?: AbortSignal }): Promise<R>;
}

/** Fluent builder for a `BatchRequest`. */
export class Batch {
  private readonly idValue: WireValue;
  private nameValue: string | undefined;
  private transactionalValue = false;
  private isolationValue: IsolationLevel | undefined;
  private durabilityValue: DurabilityLevel | undefined;
  private indexVisibilityValue: IndexVisibility | undefined;
  private readonly queriesMap: Record<string, QueryEntry> = {};
  private returnAllExplicit: boolean | undefined;
  private returnOnlyValue: string[] | undefined;
  private limitsValue: BatchLimits | undefined;
  private ctxValue: ExecCtx | null = null;

  private constructor(id: WireValue) {
    this.idValue = id;
  }

  /** Create a new batch with the given request `id` (defaults to `1`). */
  static create(id: WireValue = 1): Batch {
    return new Batch(id);
  }

  /**
   * Add an operation under `alias`.
   *
   * `op` may be a raw wire object (`BatchOpInput`) or any builder that
   * has a `.build()` method (e.g. `Query`, `UpdateBuilder`).
   *
   * `opts.returnResult` defaults to `true`; the builder omits
   * `return_result` when true and only emits `return_result: false` when
   * explicitly set to `false`.
   * `opts.after` is emitted only when non-empty.
   * `opts.when` (Epic03/C, `#646`) is a conditional-execution guard — the
   * op runs iff `when` evaluates to `true` (same `Filter` semantics as a
   * WHERE clause; see
   * `docs/dev-artifacts/design/oql-03-conditional-execution-adr.md`,
   * Decision 1). Omitted from the wire when not provided.
   * `opts.abortOnSkip` opts this entry into aborting the enclosing single-call
   * transaction if skipped; `abort_on_skip` is emitted only when true.
   */
  add(
    alias: string,
    op: BatchOpInput | Buildable,
    opts?: {
      returnResult?: boolean;
      after?: string[];
      when?: Filter;
      abortOnSkip?: boolean;
    },
  ): this {
    const resolved: BatchOpInput =
      typeof (op as Partial<Buildable>).build === 'function'
        ? (op as Buildable).build()
        : (op as BatchOpInput);

    const entry: QueryEntry = { ...resolved };

    if (opts?.returnResult === false) {
      entry.return_result = false;
    }

    if (opts?.after && opts.after.length > 0) {
      entry.after = opts.after;
    }

    if (opts?.when !== undefined) {
      entry.when = opts.when;
    }

    if (opts?.abortOnSkip === true) {
      entry.abort_on_skip = true;
    }

    this.register(alias, entry);
    return this;
  }

  /** One alias names one operation; a leading `@` is not part of it. */
  private register(alias: string, entry: QueryEntry): void {
    if (alias === '__proto__') {
      throw new BatchAliasError(alias, 'is not a usable object key');
    }
    const base = alias.startsWith('@') ? alias.slice(1) : alias;
    if (Object.hasOwn(this.queriesMap, base) || Object.hasOwn(this.queriesMap, `@${base}`)) {
      throw new BatchAliasError(base, 'is already given in this batch');
    }
    this.queriesMap[alias] = entry;
  }

  /**
   * Multi-branch conditional dispatch — builder-only sugar (no new wire
   * primitive; mirrors `Batch::switch` on the Rust side, and the ADR's
   * Decision 1: "Switch-case is confirmed as builder-only sugar").
   *
   * Registers one entry per case plus one for `defaultCase`, each tagged
   * with a complementary `when` filter so exactly one branch's op runs at
   * execution time:
   * - case 1  → `when: case1.condition`
   * - case 2  → `when: AND(NOT case1.condition, case2.condition)`
   * - ...
   * - default → `when: NOT(OR(case1.condition, case2.condition, ...))`
   */
  switchCase(
    cases: Array<{ alias: string; condition: Filter; op: BatchOpInput | Buildable }>,
    defaultCase: { alias: string; op: BatchOpInput | Buildable },
  ): this {
    const seenConditions: Filter[] = [];

    for (const { alias, condition, op } of cases) {
      const guard = seenConditions.reduceRight<Filter>(
        (acc, prior) => ({ op: 'and', filters: [{ op: 'not', filter: prior }, acc] }),
        condition,
      );
      this.add(alias, op, { when: guard });
      seenConditions.push(condition);
    }

    const defaultGuard: Filter = {
      op: 'not',
      filter: { op: 'or', filters: seenConditions },
    };
    this.add(defaultCase.alias, defaultCase.op, { when: defaultGuard });

    return this;
  }

  /**
   * Add a nested sub-batch operation under `alias`.
   *
   * `inner` may be a `Batch` instance (`.build()` is called automatically)
   * or a raw `BatchRequest` object.
   *
   * `opts.bind` maps parameter names to `FilterValue`s that the inner batch
   * can reference via `{ "$param": "name" }`. The `bind` field is omitted
   * when empty or not provided (matches the server's skip-if-empty rule).
   *
   * `opts.returnResult` and `opts.after` behave identically to `.add()`.
   */
  subBatch(
    alias: string,
    inner: Batch | BatchRequest,
    opts?: {
      bind?: Record<string, FilterValue>;
      returnResult?: boolean;
      after?: string[];
    },
  ): this {
    const resolved: BatchRequest =
      typeof (inner as Partial<Batch>).build === 'function'
        ? (inner as Batch).build()
        : (inner as BatchRequest);

    const op: BatchOpInput = { batch: resolved };

    if (opts?.bind && Object.keys(opts.bind).length > 0) {
      (op as { batch: BatchRequest; bind?: Record<string, FilterValue> }).bind =
        opts.bind;
    }

    const entry: QueryEntry = { ...op };

    if (opts?.returnResult === false) {
      entry.return_result = false;
    }

    if (opts?.after && opts.after.length > 0) {
      entry.after = opts.after;
    }

    this.register(alias, entry);
    return this;
  }

  /**
   * Add a data-dependent for-each loop under `alias`.
   *
   * `over` resolves to a list EXACTLY ONCE before the loop starts — it may be
   * a `$query` reference, an `$fn` call (`FilterValue` shape), or a literal
   * array. `inner` may be a `Batch` instance (`.build()` called automatically)
   * or a raw `BatchRequest`. The current element is bound to the parameter
   * named `bindRow` — reference it inside `inner` via `{ "$param": bindRow }`.
   *
   * `opts.returnResult` and `opts.after` behave identically to `.add()`.
   */
  forEach(
    alias: string,
    over: FilterValue,
    bindRow: string,
    inner: Batch | BatchRequest,
    opts?: {
      returnResult?: boolean;
      after?: string[];
    },
  ): this {
    const resolved: BatchRequest =
      typeof (inner as Partial<Batch>).build === 'function'
        ? (inner as Batch).build()
        : (inner as BatchRequest);

    const entry: QueryEntry = {
      over,
      bind_row: bindRow,
      for_each: resolved,
    } as QueryEntry;

    if (opts?.returnResult === false) {
      entry.return_result = false;
    }

    if (opts?.after && opts.after.length > 0) {
      entry.after = opts.after;
    }

    this.register(alias, entry);
    return this;
  }

  /** Optional batch name for logging/debugging. */
  name(n: string): this {
    this.nameValue = n;
    return this;
  }

  /**
   * Enable transactional mode. Optionally set the isolation level.
   * Sets `transactional = true`; `isolation` is omitted when not
   * provided.
   */
  transactional(isolation?: IsolationLevel): this {
    this.transactionalValue = true;
    if (isolation !== undefined) this.isolationValue = isolation;
    return this;
  }

  /** Per-request durability level. */
  durability(level: DurabilityLevel): this {
    this.durabilityValue = level;
    return this;
  }

  /** Per-request index visibility mode. */
  indexVisibility(mode: IndexVisibility): this {
    this.indexVisibilityValue = mode;
    return this;
  }

  /**
   * Override `return_all`. Omitted when unset; an explicit `true` or `false`
   * is emitted to the server.
   */
  returnAll(b: boolean): this {
    this.returnAllExplicit = b;
    return this;
  }

  /** Specific aliases to return (overrides `return_all`). */
  returnOnly(aliases: string[]): this {
    this.returnOnlyValue = aliases;
    return this;
  }

  /**
   * Set execution limits. Accepts a partial object; missing fields are
   * filled from the Rust defaults.
   */
  limits(partial: Partial<BatchLimits>): this {
    this.limitsValue = {
      max_queries: partial.max_queries ?? DEFAULT_LIMITS.max_queries,
      max_dependency_depth:
        partial.max_dependency_depth ?? DEFAULT_LIMITS.max_dependency_depth,
      max_execution_time_secs:
        partial.max_execution_time_secs ??
        DEFAULT_LIMITS.max_execution_time_secs,
      max_result_size:
        partial.max_result_size ?? DEFAULT_LIMITS.max_result_size,
      max_nesting_depth:
        partial.max_nesting_depth ?? DEFAULT_LIMITS.max_nesting_depth,
      max_iterations:
        partial.max_iterations ?? DEFAULT_LIMITS.max_iterations,
    };
    // Tree-wide bounds ride only when set; absent takes the server default.
    for (const key of ['max_total_queries', 'max_total_work', 'max_page_size', 'max_offset'] as const) {
      const bound = partial[key];
      if (bound !== undefined) this.limitsValue[key] = bound;
    }
    return this;
  }

  /**
   * Assemble the wire `BatchRequest`, validating every entry for dangling
   * references:
   *
   *  (a) a `$query` ref whose `alias` is not declared in this batch;
   *  (b) an `after` entry that names an undeclared alias (after normalizing
   *      the leading `@` and rejecting a value-path tail — same rule the
   *      server/Rust builder enforce, see `extractBaseAlias`/
   *      `splitPathTail` below);
   *  (c) `read_log`, `read_audit` or `server_metrics` beside another operation,
   *      in a transaction or in a nested body.
   *
   * Throws a descriptive `Error` on the first violation. The project has not
   * shipped yet, so this validation lives directly in `build()` — no
   * backward compatibility to preserve.
   */
  build(): BatchRequest {
    const req: BatchRequest = {
      id: this.idValue,
      queries: this.queriesMap,
    };

    if (this.nameValue !== undefined) req.name = this.nameValue;
    if (this.transactionalValue) req.transactional = true;
    if (this.isolationValue !== undefined)
      req.isolation = this.isolationValue;
    if (this.durabilityValue !== undefined)
      req.durability = this.durabilityValue;
    if (this.indexVisibilityValue !== undefined)
      req.index_visibility = this.indexVisibilityValue;
    if (this.returnAllExplicit !== undefined) req.return_all = this.returnAllExplicit;
    if (this.returnOnlyValue !== undefined) req.return_only = this.returnOnlyValue;
    if (this.limitsValue !== undefined) req.limits = this.limitsValue;

    validateBatchRequest(req);

    return req;
  }

  /**
   * Alias for {@link build}. Validation used to be opt-in here while
   * `build()` was unchecked; both now validate identically. Kept as a
   * separate method so existing call sites (and their tests) don't need to
   * change.
   */
  tryBuild(): BatchRequest {
    return this.build();
  }

  /**
   * Build and send the batch via `client.executeWithTouch(db, batch)`, which
   * handles smart-write (id-on-wire) transparently on v2 servers and falls
   * back to plain execute on v1.
   */
  execute<R>(client: BatchClient<R>, db: string, options?: { signal?: AbortSignal }): Promise<R> {
    return client.executeWithTouch(db, this.build(), options);
  }

  /** @internal Bind an execution context (set by `Db.batch()`). */
  bindCtx(ctx: ExecCtx): this {
    this.ctxValue = ctx;
    return this;
  }

  /**
   * Add a subscribe operation under `alias`.
   * Builds a `SubscribeOp` from user-friendly source config(s).
   */
  subscribe(
    alias: string,
    source: SubscribeSource | SubscribeSource[],
    opts?: SubscribeOpts,
  ): this {
    return this.add(alias, subscribe(source, opts));
  }

  /**
   * Add an unsubscribe operation under `alias`.
   */
  unsubscribe(alias: string, subId: SubId): this {
    return this.add(alias, unsubscribeOp(subId));
  }

  // ── cursors (FG-5a) ───────────────────────────────────────────────
  //
  // `CreateCursor`/`FetchNext`/`CancelCursor` are top-level `DbRequest`s,
  // NOT batch entries (there is no `BatchOp` for a cursor op — mirrors
  // `TxBegin`/`TxCommit`/`TxRollback`, which are also request-level, not
  // batch-level). These are exposed as STATIC helpers (they build a
  // standalone wire request, not an entry in `this.queriesMap`) so callers
  // never need to hand-assemble the `{ op: 'create_cursor', ... }` shape
  // themselves. Sending the built request is a transport concern (FG-5c/
  // FG-5d streaming wrappers), out of scope here.

  /**
   * Build a `DbRequest::CreateCursor` — opens a server-side cursor over
   * `query` on database `db`, with `pageSize` bounding the first (and, by
   * default, every subsequent) page. `query` may be a `Query` builder
   * instance or a raw `ReadQuery` wire object.
   */
  static createCursor(
    db: string,
    query: ReadQuery | QueryBuildable,
    pageSize: number,
  ): CreateCursorRequest {
    return buildCreateCursor(db, query, pageSize);
  }

  /**
   * Build a `DbRequest::FetchNext` — fetch the next page from an
   * already-open cursor. `pageSize` may differ per call (explicit
   * per-call backpressure); omit it to fall back to the cursor's stored
   * `createCursor`-time default (CR-B3, #769).
   */
  static fetchNext(cursorId: CursorId, pageSize?: number): FetchNextRequest {
    return buildFetchNext(cursorId, pageSize);
  }

  /**
   * Build a `DbRequest::CancelCursor` — explicitly close an open cursor.
   * Idempotent: canceling an unknown or already-closed cursor is not an
   * error on the wire.
   */
  static cancelCursor(cursorId: CursorId): CancelCursorRequest {
    return buildCancelCursor(cursorId);
  }

  /**
   * Return a typed {@link Handle} for an already-registered `alias`, enabling
   * type-safe `$query` result references (`.column()`, `.row(i)`, `.first()`,
   * `.all()`). Does NOT mutate the batch — it is an accessor only, so
   * `Batch.add()` chaining (which returns `this`) is unaffected.
   *
   * Throws if `alias` has not been declared via `.add()` / `.subBatch()` /
   * `.subscribe()`.
   */
  handle(alias: string): Handle {
    if (!(alias in this.queriesMap)) {
      throw new Error(
        `Batch.handle('${alias}'): alias not registered — add it first via .add('${alias}', …)`,
      );
    }
    return new Handle(alias);
  }

  /** Alias for {@link handle}. */
  ref(alias: string): Handle {
    return this.handle(alias);
  }

  /**
   * Build and send via the bound context. Throws if not bound.
   * Layer-2 counterpart to `execute(client, db)`.
   */
  async run(): Promise<BatchResponse> {
    if (!this.ctxValue) {
      throw new Error(
        'Batch is not bound to a Db; use db.batch() or batch.execute(client, db)',
      );
    }
    return this.ctxValue.exec(this.build());
  }
}

// ── alias normalization (mirrors shamir-query-types::batch::alias) ────
//
// JS port of `extract_base_alias`/`split_path_tail` — strips the leading
// `@` reference marker and cuts at the first `[`/`.` so `after` strings
// compare against declared aliases the same way the server and Rust
// builder do (`@users[0].id` / `users.id` → base alias `users`).

/** Strip leading `@` and cut at the first `[` or `.`. */
function extractBaseAlias(s: string): string {
  const stripped = s.startsWith('@') ? s.slice(1) : s;
  const idx = findPathTailIndex(stripped);
  return idx === -1 ? stripped : stripped.slice(0, idx);
}

/**
 * If `s` carries a path tail (`[`/`.` after the base alias), return
 * `[baseAlias, pathTail]`; otherwise `null`.
 *
 * `after` is alias-only ordering — it never resolves a value path the way
 * `$query` does, so a path tail here is almost always a developer mistake
 * ("I thought `after` pointed at a specific field").
 */
function splitPathTail(s: string): [string, string] | null {
  const stripped = s.startsWith('@') ? s.slice(1) : s;
  const idx = findPathTailIndex(stripped);
  if (idx === -1) return null;
  return [stripped.slice(0, idx), stripped.slice(idx)];
}

function findPathTailIndex(s: string): number {
  const bracket = s.indexOf('[');
  const dot = s.indexOf('.');
  if (bracket === -1) return dot;
  if (dot === -1) return bracket;
  return Math.min(bracket, dot);
}

/**
 * Validate every entry's `$query` refs and `after` dependencies against the
 * batch's declared aliases. Throws a descriptive `Error` on the first
 * violation (unknown alias in either, a garbage path tail in `after`, or an
 * operation that has to stand alone and does not).
 */
function validateBatchRequest(req: BatchRequest): void {
  const misuse = soleOpMisuse(req);
  if (misuse !== undefined) throw new Error(`Batch.build: ${misuse}`);

  const declared = new Set(Object.keys(req.queries));

  for (const [alias, entry] of Object.entries(req.queries)) {
    // (a) $query refs anywhere in the entry's filter/value tree.
    for (const ref of collectQueryRefs(entry)) {
      const base = extractBaseAlias(ref);
      if (!declared.has(base)) {
        throw new Error(
          `Batch.build: entry '${alias}' references unknown $query alias '${base}' ` +
            `(declared: ${[...declared].sort().join(', ') || '∅'})`,
        );
      }
    }

    // (b) `after` dependencies must name declared aliases, with no path tail.
    if (entry.after) {
      for (const dep of entry.after) {
        const tail = splitPathTail(dep);
        if (tail !== null) {
          const [base, path] = tail;
          throw new Error(
            `Batch.build: entry '${alias}' has after-dependency '${base}${path}' that carries ` +
              `a value-path tail, but 'after' is alias-only ordering and never resolves a path; ` +
              `use a bare alias, or a '$query' reference if you need the value`,
          );
        }
        const base = extractBaseAlias(dep);
        if (!declared.has(base)) {
          throw new Error(
            `Batch.build: entry '${alias}' has after-dependency '${base}' ` +
              `that is not declared in this batch`,
          );
        }
      }
    }
  }
}

// ── $query-ref collection (for build() validation) ───────────────────
//
// These helpers recursively walk a built `QueryEntry` looking for
// `{ $query: alias, path? }` values. They cover every position a
// `FilterValue` can appear: filter leaves (`value`, `values[]`, `from`,
// `to`), composite filters (`and`/`or`/`not`), and value composites
// (`$fn.args`, `$expr.args`, `$cond.then`/`$cond.else`, `$param`→none,
// plain arrays, and `SubBatchOp.bind` maps).

/** Recursive collector: yields every `$query` alias referenced in `fv`. */
function collectFromFilterValue(fv: FilterValue, out: string[]): void {
  if (fv === null || fv === undefined) return;
  if (typeof fv === 'boolean' || typeof fv === 'number' || typeof fv === 'bigint' || typeof fv === 'string') {
    return;
  }
  if (fv instanceof Uint8Array) return;
  if (Array.isArray(fv)) {
    for (const item of fv) collectFromFilterValue(item, out);
    return;
  }
  // Object-shaped FilterValue.
  const obj = fv as Record<string, unknown>;
  if ('$query' in obj && typeof obj.$query === 'string') {
    out.push(obj.$query as string);
    return;
  }
  if ('$ref' in obj) return; // field ref — no nested query alias.
  if ('$param' in obj) return; // param name — not a query alias.
  if ('$fn' in obj) {
    const fn = obj.$fn;
    if (typeof fn === 'string') return; // FnCall::Simple — no args.
    if (fn && typeof fn === 'object') {
      const args = (fn as { args?: unknown[] }).args;
      if (Array.isArray(args)) for (const a of args) collectFromFilterValue(a as FilterValue, out);
    }
    return;
  }
  if ('$expr' in obj) {
    const args = (obj.$expr as { args?: unknown[] }).args;
    if (Array.isArray(args)) for (const a of args) collectFromFilterValue(a as FilterValue, out);
    return;
  }
  if ('$cond' in obj) {
    const c = obj.$cond as { if?: unknown; then?: unknown; else?: unknown };
    if (c.if) collectFromFilter(c.if as Filter, out);
    if (c.then !== undefined) collectFromFilterValue(c.then as FilterValue, out);
    if (c.else !== undefined) collectFromFilterValue(c.else as FilterValue, out);
    return;
  }
}

/** Recursive collector over a `Filter` tree. */
function collectFromFilter(f: Filter, out: string[]): void {
  switch (f.op) {
    case 'and':
    case 'or':
      for (const sub of f.filters) collectFromFilter(sub, out);
      return;
    case 'not':
      collectFromFilter(f.filter, out);
      return;
    case 'eq':
    case 'ne':
    case 'gt':
    case 'gte':
    case 'lt':
    case 'lte':
    case 'field':
    case 'contains':
      collectFromFilterValue(f.value, out);
      return;
    case 'in':
    case 'not_in':
    case 'contains_any':
    case 'contains_all':
      for (const v of f.values) collectFromFilterValue(v, out);
      return;
    case 'between':
      collectFromFilterValue(f.from, out);
      collectFromFilterValue(f.to, out);
      return;
    case 'computed':
      collectFromFilterValue(f.value, out);
      if (f.expr_args) for (const v of f.expr_args) collectFromFilterValue(v, out);
      return;
    case 'value_compare':
      collectFromFilterValue(f.left, out);
      collectFromFilterValue(f.right, out);
      return;
    // leaf filters with no FilterValue positions.
    case 'like':
    case 'i_like':
    case 'regex':
    case 'is_null':
    case 'is_not_null':
    case 'exists':
    case 'not_exists':
    case 'fts':
    case 'vector_similarity':
      return;
    default: {
      // Exhaustiveness guard — if a new variant appears, this fails at compile
      // time when the switch is tightened; at runtime we no-op.
      const _exhaustive: never = f;
      void _exhaustive;
      return;
    }
  }
}

/**
 * Collect every `$query` alias referenced inside a built `QueryEntry`.
 * Covers: top-level `ReadQuery.where`, `SubBatchOp` (bind map + nested
 * queries), and `SubscribeOp.deliver.batch.bind`. Recurses into nested
 * sub-batches so deeply-nested refs are caught.
 */
function collectQueryRefs(entry: QueryEntry): string[] {
  const out: string[] = [];
  collectFromEntry(entry as Record<string, unknown>, out);
  return out;
}

/** Recursive walker over a single entry object. */
function collectFromEntry(e: Record<string, unknown>, out: string[]): void {
  // ReadQuery.where
  if (e.where && typeof e.where === 'object') {
    collectFromFilter(e.where as Filter, out);
  }

  // QueryEntry.when (Epic03/C, #646) — conditional-execution guard, same
  // `Filter` grammar as `where`, so it may carry `$query` refs that must be
  // validated identically (unknown-alias / self-reference checks).
  if (e.when && typeof e.when === 'object') {
    collectFromFilter(e.when as Filter, out);
  }

  // SubBatchOp: { batch: BatchRequest, bind?: Record<string, FilterValue> }
  // — `bind` lives on the entry itself, not inside `batch`.
  if (e.batch && typeof e.batch === 'object') {
    // bind map on this entry.
    if (e.bind && typeof e.bind === 'object') {
      for (const v of Object.values(e.bind as Record<string, unknown>)) {
        collectFromFilterValue(v as FilterValue, out);
      }
    }
    // recurse into the inner batch's queries.
    const sub = e.batch as { queries?: Record<string, unknown> };
    if (sub.queries) {
      for (const inner of Object.values(sub.queries)) {
        if (inner && typeof inner === 'object') {
          collectFromEntry(inner as Record<string, unknown>, out);
        }
      }
    }
  }

  // ForEachOp: { over: FilterValue, bind_row: string, for_each: BatchRequest }
  // — `over` lives on the entry itself, not inside `for_each`.
  if (e.for_each && typeof e.for_each === 'object') {
    if (e.over !== undefined) {
      collectFromFilterValue(e.over as FilterValue, out);
    }
    const sub = e.for_each as { queries?: Record<string, unknown> };
    if (sub.queries) {
      for (const inner of Object.values(sub.queries)) {
        if (inner && typeof inner === 'object') {
          collectFromEntry(inner as Record<string, unknown>, out);
        }
      }
    }
  }

  // DeliverMode.batch (inside SubscribeOp.deliver) — shape:
  //   { batch: { batch: BatchRequest, bind?: Record<string, FilterValue> } }
  if (e.deliver && typeof e.deliver === 'object') {
    const d = e.deliver as { batch?: { bind?: Record<string, unknown> } };
    if (d.batch?.bind) {
      for (const v of Object.values(d.batch.bind)) {
        collectFromFilterValue(v as FilterValue, out);
      }
    }
  }
}
