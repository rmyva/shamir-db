/**
 * `CursorIterator` (FG-5d) — idiomatic async iterator wrapper over the
 * server-side cursor wire protocol (FG-5a/FG-5b), the TS-side equivalent of
 * the Rust SDK's `CursorStream` (FG-5c, `crates/client/shamir-client/src/cursor_stream.rs`).
 *
 * Implements `AsyncIterableIterator<Record<string, WireValue>>` so callers
 * consume it with `for await (const record of cursor) { ... }` — one record
 * at a time, NOT one page at a time, matching FG-5c's per-record granularity
 * and fixing the "materializes as array" problem on the TS client side too.
 *
 * Internally issues `create_cursor` on the first `next()` call, then
 * `fetch_next` whenever the current page's buffer drains, until the server
 * reports `has_more: false`.
 *
 * # Errors
 *
 * Unlike the Rust SDK (which wraps every yielded item in a `Result`), TS
 * errors propagate as THROWN exceptions — `sendRequest` (backed by
 * `ShamirClient.sendDbRequest`) already converts any `DbResponse` with
 * `kind === 'error'` into a thrown {@link ShamirDbError} (see
 * `client.ts`'s `readLoop`), so every cursor error code FG-5b defined
 * (`cursor_not_found` / `cursor_expired` / `cursor_limit_exceeded` /
 * `cursor_temporal_not_supported`) surfaces this way automatically. A
 * `for await` loop that hits one throws naturally, exactly like a sync
 * generator throwing mid-iteration. There is deliberately no `Result`-style
 * wrapped-error item type here — that would be unidiomatic in TS.
 *
 * # Cleanup on early exit — a real improvement over the Rust SDK, not just parity
 *
 * Rust's `Drop` is synchronous, so FG-5c's `CursorStream` could not run a
 * network call when a stream was dropped early and had to rely solely on
 * the server-side idle-timeout (60s default, FG-5b) as the backstop for an
 * abandoned stream.
 *
 * TypeScript's `AsyncIterator.return()` is itself `async` and IS awaited by
 * the JS runtime on every `for await...of` early exit (`break`, `return`,
 * or an exception thrown inside the loop body) — per the language's own
 * async-iterator protocol (see the `Symbol.asyncIterator` proposal /
 * ECMA-262 `IteratorClose`). This lets {@link CursorIterator.return} send
 * `cancel_cursor` DETERMINISTICALLY on every early exit, which is strictly
 * better than the Rust SDK's story rather than merely equivalent — so this
 * class does that instead of punting to the idle-timeout backstop by
 * default.
 *
 * The idle-timeout backstop still matters for exactly one remaining case:
 * a caller that holds the iterator without ever using a `for await` loop
 * (never calls `next()` again, never calls `.close()`/`.return()`, simply
 * drops the reference). JS has no deterministic destructors, so THAT
 * specific case still relies on the server-side idle-timeout reaper, same
 * as the Rust SDK.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { ReadQuery } from '../types/read/query.js';
import type { WireValue } from '../types/write/write.js';
import type { CursorId, CursorPageResponse } from '../types/read/cursor.js';
import { createCursor, fetchNext, cancelCursor } from '../builders/read/cursor.js';
import { isCursorHandleLost } from '../support/errors.js';

/** Something that has a `.build()` method returning a `ReadQuery`. */
export interface QueryBuildable {
  build(): ReadQuery;
}

/** A single materialized record — one page's worth of buffered rows. */
type CursorRecord = Record<string, WireValue>;

/**
 * Round-trips one wire request object and returns the decoded `DbResponse`.
 * Injected by the caller (dependency injection) so this module never needs
 * visibility into `ShamirClient`'s private `sendDbRequest` — see
 * `ShamirClient.streamCursor` for the bound closure that supplies this.
 */
export type SendCursorRequest = (req: object) => Promise<Record<string, unknown>>;

/**
 * Pull-based async iterator over a server-side cursor. Obtained via
 * {@link ShamirClient.streamCursor} or `Db.cursor`.
 */
export class CursorIterator implements AsyncIterableIterator<CursorRecord> {
  /** Server-assigned cursor id, set once `create_cursor` succeeds. */
  private _cursorId: CursorId | undefined;
  /** Not-yet-yielded records from the most recently fetched page. */
  private buffer: CursorRecord[] = [];
  /** Read offset into `buffer` — see `position`'s own doc comment (P-5). */
  private position = 0;
  /** Whether another `fetch_next` should be attempted once `buffer` drains. */
  private hasMore = true;
  /** Set once the cursor is known to be closed (drained or explicitly closed). */
  private done = false;
  /** A fetch or open whose reply was lost: the server position is unknown. */
  private lost: Error | undefined;
  /** Whether an explicit close may retry a failed cancellation. */
  private retryCancel = false;
  /**
   * CR-C1 (R-10): internal serialization chain for `next()`. Two overlapping
   * calls to `next()` (before the first resolves — e.g. a caller that
   * doesn't `await` each iteration, or manually drives `.next()` from two
   * spots) would otherwise both reach `sendRequest` concurrently; on the
   * FIRST call both could race to issue `createCursor`, leaking the loser's
   * cursor server-side until idle-timeout (nothing ever cancels it, since
   * the caller only ends up holding the winner's `_cursorId`). Chaining
   * every call's work onto this promise makes a second overlapping call
   * queue behind the first instead of racing it.
   */
  private pending: Promise<IteratorResult<CursorRecord>> = Promise.resolve({
    done: false,
    value: undefined as unknown as CursorRecord,
  });

  constructor(
    private readonly sendRequest: SendCursorRequest,
    private readonly db: string,
    private readonly query: ReadQuery | QueryBuildable,
    private pageSize: number,
  ) {}

  /**
   * Records per page for every fetch from now on; a page already buffered is
   * handed out first.
   */
  setPageSize(pageSize: number): this {
    if (!Number.isInteger(pageSize) || pageSize < 1 || pageSize > 0xffff_ffff) {
      throw new RangeError('pageSize must be a positive u32');
    }
    this.pageSize = pageSize;
    return this;
  }

  /**
   * The server-assigned cursor id, once known. `undefined` until the first
   * page has been fetched (the underlying `create_cursor` round-trip has
   * not completed yet — e.g. `next()` was never called, or the very first
   * call is still in flight). Exposed primarily for tests that need to
   * drive a raw follow-up request against the same id, mirroring FG-5c's
   * Rust `CursorStream::cursor_id()` accessor.
   */
  get cursorId(): CursorId | undefined {
    return this._cursorId;
  }

  [Symbol.asyncIterator](): AsyncIterableIterator<CursorRecord> {
    return this;
  }

  async next(): Promise<IteratorResult<CursorRecord>> {
    // CR-C1 (R-10): chain onto the pending promise rather than running
    // `doNext()` immediately — serializes overlapping `next()` calls so a
    // second call queues behind the first instead of racing it (see
    // `pending`'s doc comment). `.then()` runs `doNext()` only once the
    // previous call's work (success OR failure) has settled; the NEW
    // `pending` becomes this call's own result so a THIRD overlapping call
    // queues behind this one in turn.
    const result = this.pending.then(
      () => this.doNext(),
      () => this.doNext(),
    );
    this.pending = result;
    return result;
  }

  /**
   * The actual per-call `next()` work, run serialized behind `pending`. Uses
   * a loop (not recursion) over empty-but-`hasMore` pages — a legal but
   * pathological server response shape (e.g. every row on a page filtered
   * client-invisible) — so a pathological "every page comes back empty but
   * has_more stays true" server bug cannot grow this call's stack
   * unboundedly (should never happen given CR-B4's `has_more` fix landed
   * server-side, but a client shouldn't rely on server correctness for its
   * own stack safety).
   */
  private async doNext(): Promise<IteratorResult<CursorRecord>> {
    if (this.done) {
      return { done: true, value: undefined };
    }

    for (;;) {
      if (this.position >= this.buffer.length) {
        if (this._cursorId === undefined) {
          if (this.lost !== undefined) throw this.lost;
          try {
            const resp = await this.sendRequest(createCursor(this.db, this.query, this.pageSize));
            if (this.done) return { done: true, value: undefined };
            this.applyPage(resp);
          } catch (err) {
            if ((err as { unknownOutcome?: unknown } | null)?.unknownOutcome === true) {
              this.lost = err as Error;
            }
            // Without the marker, this failure is not treated as a lost reply;
            // leave the iterator open so the caller may try opening again.
            throw this.lost ?? err;
          }
        } else if (this.hasMore) {
          // Fetching again would skip the lost page: end with the same error.
          if (this.lost !== undefined) throw this.lost;
          let resp: Record<string, unknown>;
          try {
            resp = await this.sendRequest(fetchNext(this._cursorId, this.pageSize));
          } catch (err) {
            if (isCursorHandleLost(err)) this.discard();
            else if ((err as { unknownOutcome?: unknown }).unknownOutcome === true) this.lost = err as Error;
            throw err;
          }
          if (this.done) return { done: true, value: undefined };
          this.applyPage(resp);
        } else {
          this.done = true;
          return { done: true, value: undefined };
        }
      }

      if (this.position < this.buffer.length) {
        const value = this.buffer[this.position];
        this.position += 1;
        return { done: false, value };
      }
      // Buffer drained again immediately (e.g. a legal-but-pathological
      // empty page with has_more still true) — loop to try the next page
      // rather than yielding a bogus `done` or recursing.
    }
  }

  /** Drop a server-invalidated cursor handle; the error still propagates.
   *  The server has confirmed it does not know the cursor any more, so the
   *  ambiguity of an earlier lost reply is resolved: nothing is pending on
   *  the server side and `lost` is cleared. */
  private discard(): void {
    this.done = true;
    this.hasMore = false;
    this._cursorId = undefined;
    this.retryCancel = false;
    this.lost = undefined;
    this.buffer = [];
    this.position = 0;
  }

  /**
   * Unwrap a `create_cursor`/`fetch_next` response into the buffer + more
   * flag. Throws on an unexpected `kind`, matching `ShamirClient.execute`'s
   * existing convention — never silently swallowed into `done: true`.
   */
  private applyPage(resp: Record<string, unknown>): void {
    if (resp.kind !== 'cursor_page') {
      throw new Error(
        `unexpected DbResponse kind for cursor page fetch: ${(resp.kind as string) ?? 'missing'}`,
      );
    }
    const page = resp as unknown as CursorPageResponse;
    this._cursorId = page.cursor_id;
    this.buffer = page.page.records;
    // A fresh page always starts unread — reset the index-based read
    // position (P-5: `buffer.shift()` was O(n) per read; an index avoids
    // re-indexing the whole array on every record).
    this.position = 0;
    this.hasMore = page.has_more;
    this.retryCancel = false;
  }

  /**
   * Send `cancel_cursor` deterministically (see the module doc comment for
   * why this is safe/beneficial in TS unlike Rust's `Drop`). A no-op if no
   * cursor was ever created (`next()` was never called) or the cursor is
   * already known to be done (drained or already closed).
   *
   * Called automatically by the JS runtime on every `for await...of` early
   * exit (`break`, `return`, or an exception in the loop body) per the
   * async-iterator protocol — INCLUDING as part of unwinding an exception
   * thrown from inside the loop body (JS's `IteratorClose` calls `.return()`
   * during exception propagation, not just on a clean `break`). An
   * unexpected `cancel_cursor` response kind is thrown into the shared
   * catch even on the implicit path: there it is only logged (`console.warn`)
   * and the retry flag is retained, so the original loop error still
   * propagates while an explicit close can re-cancel afterwards.
   *
   * N-9 (CR-D5, #786): a manual driver (calling `.next()` and `.return()`
   * directly rather than via `for await...of`, which always awaits each
   * `next()` before the next call) can overlap an in-flight `next()` with a
   * `return()` call. Without waiting for `pending` first, this method's own
   * cleanup (`buffer = []`, `position = 0`) could run BEFORE the in-flight
   * `doNext()` finishes and calls `applyPage`, which would repopulate
   * `buffer`/`position`/`hasMore` right after `return()` just cleared them —
   * silently undoing the cancellation from the caller's point of view.
   * Awaiting `this.pending` first serializes against that in-flight call,
   * mirroring `next()`'s own chaining convention (see `pending`'s doc
   * comment above), so this method's cleanup always runs LAST.
   *
   * One related case is handled by the serialized return itself: `return()`
   * queued behind the FIRST `next()` waits for its cursor id, then cancels it.
   */
  async return(): Promise<IteratorResult<CursorRecord>> {
    const result = this.pending.then(
      () => this.doReturn(false),
      () => this.doReturn(false),
    );
    this.pending = result;
    return result;
  }

  private async doReturn(explicit: boolean): Promise<IteratorResult<CursorRecord>> {
    if (this._cursorId === undefined && this.lost !== undefined) {
      // The server may have created a cursor before its reply was lost. The
      // caller must be told that close could not establish or cancel it.
      throw this.lost;
    }
    if ((!this.done || this.retryCancel) && this._cursorId !== undefined) {
      try {
        const resp = await this.sendRequest(cancelCursor(this._cursorId));
        if (resp.kind !== 'cursor_closed') {
          // Throw even on the implicit path: the catch below warns and keeps
          // the retry flag, so an explicit close can re-cancel afterwards.
          throw new Error(
            `CursorIterator: unexpected DbResponse kind for cancel_cursor: ${
              (resp.kind as string) ?? 'missing'
            }`,
          );
        }
        this.retryCancel = false;
      } catch (err) {
        if (isCursorHandleLost(err)) {
          this.discard();
        } else {
          this.done = true;
          this.buffer = [];
          this.position = 0;
          this.retryCancel = true;
          if (explicit) throw err;
          // Implicit IteratorClose must preserve the original loop error.
          // eslint-disable-next-line no-console
          console.warn('CursorIterator: cancel_cursor request failed during return()', err);
        }
      }
    }
    this.done = true;
    this.buffer = [];
    this.position = 0;
    return { done: true, value: undefined };
  }

  /** Force-close locally after the underlying transport terminates. Buffered data is discarded. */
  terminate(): void {
    this.done = true;
    this.hasMore = false;
    this.retryCancel = false;
    this.buffer = [];
    this.position = 0;
  }

  /**
   * Explicit alias for `return()` for manual drivers. Unlike implicit
   * `IteratorClose`, it reports cancellation failures and keeps a known cursor
   * available for retry.
   */
  async close(): Promise<void> {
    const result = this.pending.then(
      () => this.doReturn(true),
      () => this.doReturn(true),
    );
    this.pending = result;
    await result;
  }
}
