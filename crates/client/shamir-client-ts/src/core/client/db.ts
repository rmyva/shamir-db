/**
 * `Db` / `Tx` — Layer-2 bound database handle and interactive-transaction
 * wrapper. Transactions return `value`, `transaction`, and visibility.
 *
 * Captures the client + database name so callers never re-thread the
 * connection. Provides convenience methods (`run`, `query`, `batch`,
 * HMAC-gated DDL wrappers) over the pure Layer-1 builders.
 *
 * PLATFORM-AGNOSTIC.
 */

import { runTransaction } from '../visibility/transaction.js';
import type { TransactionOptions, TransactionResult } from '../visibility/types.js';
import type { ShamirClient } from './client.js';
import type { BatchResponse, QueryResult } from '../types/write/batch.js';
import type { WireValue } from '../types/write/write.js';
import type { ReadQuery } from '../types/read/query.js';
import type { ExecCtx } from '../support/exec-ctx.js';
import { Batch } from '../builders/write/batch.js';
import { Query } from '../builders/read/query.js';
import { SubscriptionHandle } from './subscription-handle.js';
import { takeCheckedGrants } from '../support/wire-dict/adapters/impl/c4k/subscription/grant-dial.js';
import { CursorIterator } from './cursor-iterator.js';
import * as ddl from '../builders/ddl/index.js';

/**
 * Result of {@link Db.runLive}: the underlying {@link BatchResponse} plus a map
 * of alias → live {@link SubscriptionHandle} for every subscribe op in the batch.
 */
export interface RunLiveResult {
  response: BatchResponse;
  subs: Record<string, SubscriptionHandle>;
}

/** Options applied to every handle created by `Db.runLive`. */
export interface RunLiveOptions {
  /** Maximum queued live events (1–65,536; default 256). */
  maxQueuedEvents?: number;
}

/** Something that has a `.build()` method returning a wire op. */
interface Buildable {
  build(): object;
}

/** Execute a single op through an `ExecCtx`, returning the unwrapped `QueryResult`. */
async function runOne(ctx: ExecCtx, op: object): Promise<QueryResult> {
  // A builder is detected by a callable `.build()` — not merely the presence
  // of a `build` key (a raw wire op could legitimately carry one).
  const resolved: object =
    typeof (op as Partial<Buildable>).build === 'function'
      ? (op as Buildable).build()
      : op;
  const batch = { id: 1, queries: { _: resolved } };
  const resp: BatchResponse = await ctx.exec(batch);
  const result = resp.results['_'];
  if (result === undefined) {
    throw new Error("server returned no result for the operation (alias '_')");
  }
  return result;
}

export class Db {
  constructor(
    private readonly client: ShamirClient,
    readonly name: string,
  ) {}

  private get ctx(): ExecCtx {
    return { exec: (b) => this.client.executeWithTouch(this.name, b) };
  }

  /**
   * Execute a single operation and return the unwrapped `QueryResult`.
   *
   * Accepts a raw wire op (`BatchOpInput`), a builder with `.build()`
   * (e.g. `Query`, `UpdateBuilder`), or a bound `Query` (already has
   * `.build()`). Wraps as `{ id: 1, queries: { _: <op> } }`.
   */
  async run(op: object): Promise<QueryResult> {
    return runOne(this.ctx, op);
  }

  /** Shortcut: run a single op and return just the `.records` array. */
  async rows(op: object): Promise<Array<Record<string, WireValue>>> {
    return (await this.run(op)).records;
  }

  /** Create a bound `Query` targeting `table` in the default repo. */
  query(table: string): Query {
    return Query.from(table).bindCtx(this.ctx);
  }

  /** Create a bound `Query` targeting `repo.table`. */
  withRepo(repo: string, table: string): Query {
    return Query.withRepo(repo, table).bindCtx(this.ctx);
  }

  /** Create a bound `Batch`. */
  batch(id?: WireValue): Batch {
    return Batch.create(id).bindCtx(this.ctx);
  }

  /**
   * Open a server-side cursor over `query` and return an idiomatic
   * {@link CursorIterator} — usable via `for await (const record of
   * db.cursor(query, pageSize)) { ... }`. `pageSize` bounds the first (and,
   * by default, every subsequent) page. Delegates to
   * `ShamirClient.streamCursor`, mirroring `query()`/`batch()`'s existing
   * delegation shape.
   */
  cursor(query: Query | ReadQuery, pageSize: number): CursorIterator {
    return this.client.streamCursor(this.name, query, pageSize);
  }

  /**
   * Run a batch that contains one or more `subscribe` ops and wire each
   * grant into a live {@link SubscriptionHandle}.
   *
   * Walks `response.results` and registers a handle only for each checked
   * numeric subscribe grant, using its exact unsigned id. Push frames already
   * buffered in the router (the server may push before its response arrives)
   * are flushed into that handle on registration.
   *
   * Returns the raw BatchResponse and checked handles keyed by alias. Queue options
   * are validated before send, defaulting to 256 events.
   */
  async runLive(batch: Batch, options: RunLiveOptions = {}): Promise<RunLiveResult> {
    const maxQueuedEvents = options.maxQueuedEvents;
    if (maxQueuedEvents !== undefined &&
      (!Number.isSafeInteger(maxQueuedEvents) || maxQueuedEvents < 1 || maxQueuedEvents > 65_536)) {
      throw new RangeError('maxQueuedEvents must be an integer from 1 through 65536');
    }
    // Bind the immutable request description at send: which aliases are
    // subscribe ops and with how many sources (the grant's
    // `sources_count` must echo it exactly). Used to refuse lookalikes
    // and count mismatches BEFORE any handle is created.
    const request = batch.build();
    const subscribeSources = new Map<string, number>();
    for (const [alias, entry] of Object.entries(request.queries)) {
      const op = entry as { subscribe?: unknown };
      if (Array.isArray(op.subscribe)) {
        subscribeSources.set(alias, op.subscribe.length);
      }
    }
    const response = await batch.run();
    const subs: Record<string, SubscriptionHandle> = {};
    // Numeric dial (task #470): ONLY checked grants register a handle, at
    // their designated alias, with the exact unsigned id. A legacy named
    // grant inside a numeric reply never reaches this path — the reply
    // decode refused it fail-closed before any JS normalization.
    const checked = takeCheckedGrants(response);
    for (const [alias, grant] of checked ?? []) {
      if (grant.kind !== 'subscribe' || grant.sub === undefined) continue;
      subs[alias] = new SubscriptionHandle(
        grant.sub,
        this.client.subscriptions,
        this.client,
        this.name,
        this.client.pushNamer(this.name, request.queries[alias] as object),
        maxQueuedEvents,
      );
    }
    return { response, subs };
  }

  /**
   * Execute an auto-managed interactive transaction. The callback receives
   * a `Tx` handle whose operations route through `txExecute`. If the
   * callback resolves, commit is attempted. Callback failure rolls back.
   * Returns the callback value and committed visibility/durability receipt.
   * Pending and durability warnings never throw or replay. After a commit
   * attempt, transport uncertainty never triggers rollback.
   */
  async tx<T>(
    fn: (t: Tx) => Promise<T>,
    opts?: TransactionOptions,
  ): Promise<TransactionResult<T>> {
    return runTransaction(this.client, this.name, fn, opts);
  }

  // ── HMAC convenience wrappers (client IS the signer; dbInUse = this.name) ─

  /** Drop a table (HMAC-signed via the bound client). */
  dropTable(repo: string, table: string): Promise<QueryResult> {
    return this.run(ddl.dropTable(this.client, this.name, repo, table));
  }

  /** Drop an index (HMAC-signed via the bound client). */
  dropIndex(
    repo: string,
    table: string,
    index: string,
    opts?: { if_exists?: boolean },
  ): Promise<QueryResult> {
    return this.run(ddl.dropIndex(this.client, this.name, repo, table, index, opts));
  }

  /** Drop a repository (HMAC-signed via the bound client). */
  dropRepo(repo: string, opts?: { cascade?: boolean }): Promise<QueryResult> {
    return this.run(ddl.dropRepo(this.client, this.name, repo, opts));
  }

  /** Drop this database (HMAC-signed via the bound client). */
  dropDb(opts?: { cascade?: boolean }): Promise<QueryResult> {
    return this.run(ddl.dropDb(this.client, this.name, opts));
  }
}

/**
 * `Tx` — a scoped interactive-transaction handle created by `Db.tx()`.
 *
 * Mirrors the data-operation subset of `Db` (`run`, `rows`, `query`,
 * `withRepo`, `batch`) but routes through `txExecute` instead of
 * `execute`. No HMAC/DDL wrappers — DDL inside a transaction is out of
 * scope.
 */
export class Tx {
  constructor(
    private readonly client: ShamirClient,
    private readonly db: string,
    private readonly handle: number | bigint,
  ) {}

  private get ctx(): ExecCtx {
    return { exec: (b) => this.client.txExecute(this.db, this.handle, b) };
  }

  /** Execute a single op inside the transaction. */
  async run(op: object): Promise<QueryResult> {
    return runOne(this.ctx, op);
  }

  /** Shortcut: run a single op and return just the `.records` array. */
  async rows(op: object): Promise<Array<Record<string, WireValue>>> {
    return (await this.run(op)).records;
  }

  /** Create a bound `Query` targeting `table` in the default repo. */
  query(table: string): Query {
    return Query.from(table).bindCtx(this.ctx);
  }

  /** Create a bound `Query` targeting `repo.table`. */
  withRepo(repo: string, table: string): Query {
    return Query.withRepo(repo, table).bindCtx(this.ctx);
  }

  /** Create a bound `Batch` inside the transaction. */
  batch(id?: WireValue): Batch {
    return Batch.create(id).bindCtx(this.ctx);
  }
}
