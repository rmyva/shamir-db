import { describe, it, expect, vi } from 'vitest';
import { CursorIterator, type SendCursorRequest } from '../cursor-iterator.js';
import type { ReadQuery } from '../../types/read/query.js';
import { ShamirDbError, ConnectionLostError, ShamirTimeoutError } from '../../support/errors.js';

/** Minimal `ReadQuery` fixture — the iterator never inspects its shape. */
const query = { from: { repo: 'main', table: 'items' } } as unknown as ReadQuery;

/** Build a `cursor_page` response object with `n` numbered records. */
function page(
  cursorId: number,
  records: Array<Record<string, unknown>>,
  hasMore: boolean,
): Record<string, unknown> {
  return {
    kind: 'cursor_page',
    cursor_id: cursorId,
    page: { records, stats: null },
    has_more: hasMore,
  };
}

describe('CursorIterator', () => {
  // Red before (#2839): the page was sent, and the server dropped it.
  it('sends nothing for a query with a page of its own', async () => {
    const sendRequest: SendCursorRequest = vi.fn(async () => page(1, [], false));
    const limited = { ...query, pagination: { mode: 'LimitOffset', limit: 5, offset: 0 } } as ReadQuery;
    const iter = new CursorIterator(sendRequest, 'app', limited, 10);
    await expect(iter.next()).rejects.toThrow('its query has no limit, offset, page or after');
    await iter.return();
    expect(sendRequest).not.toHaveBeenCalled();
  });

  // -------------------------------------------------------------------
  // R-10: `.next()` serialization — two overlapping calls must not both
  // reach `sendRequest` with `create_cursor` (which would leak the
  // loser's cursor server-side).
  // -------------------------------------------------------------------

  it('serializes two overlapping next() calls into exactly one create_cursor request', async () => {
    let createCursorCalls = 0;
    let resolveFirst!: (v: Record<string, unknown>) => void;

    const sendRequest: SendCursorRequest = vi.fn((req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') {
        createCursorCalls += 1;
        return new Promise((resolve) => {
          resolveFirst = resolve;
        });
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    // Fire two overlapping next() calls BEFORE the first create_cursor
    // round-trip resolves.
    const p1 = iter.next();
    const p2 = iter.next();

    // `next()` chains its work onto a promise (see `pending`'s doc comment
    // in cursor-iterator.ts), so `doNext()` runs as a microtask rather than
    // synchronously inside `next()` itself — let the microtask queue drain
    // once before asserting how many `sendRequest` calls have happened so
    // far. This does NOT weaken the assertion: if `next()` raced instead of
    // serializing, BOTH calls' `doNext()` would still have reached
    // `sendRequest` by the time this microtask flush completes, since
    // nothing here awaits the actual (still-unresolved) `create_cursor`
    // response.
    await Promise.resolve();
    await Promise.resolve();

    // Only one create_cursor request should have been issued so far — the
    // second next() must be queued behind the first, not racing it.
    expect(createCursorCalls).toBe(1);

    // Resolve the create_cursor round-trip with a 2-row page (has_more:
    // false, so no fetch_next is needed to satisfy both next() calls).
    resolveFirst(page(1, [{ id: 'a' }, { id: 'b' }], false));

    const r1 = await p1;
    const r2 = await p2;

    expect(createCursorCalls).toBe(1);
    expect(r1).toEqual({ done: false, value: { id: 'a' } });
    expect(r2).toEqual({ done: false, value: { id: 'b' } });
  });

  it('does not retain a create_cursor failure whose outcome is marked known', async () => {
    const lost = new ConnectionLostError(new Error('peer eof'), false);
    const sendRequest: SendCursorRequest = vi.fn(async () => { throw lost; });
    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    await expect(iter.next()).rejects.toBe(lost);
    await expect(iter.next()).rejects.toBe(lost);
    await expect(iter.close()).resolves.toBeUndefined();
    expect(sendRequest).toHaveBeenCalledTimes(2);
  });

  it('remembers a sent request timeout with unknown outcome and never retries', async () => {
    const lost = new ShamirTimeoutError('request', 100, true);
    const sendRequest: SendCursorRequest = vi.fn(async () => { throw lost; });
    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    await expect(iter.next()).rejects.toBe(lost);
    await expect(iter.next()).rejects.toBe(lost);
    await expect(iter.close()).rejects.toBe(lost);
    expect(lost.unknownOutcome).toBe(true);
    expect(lost.retryable).toBe(false);
    expect(sendRequest).toHaveBeenCalledTimes(1);
  });

  it('does not guess that an unmarked request timeout lost create_cursor', async () => {
    const timeout = new ShamirTimeoutError('request', 100, false);
    let createCursorCalls = 0;
    const sendRequest: SendCursorRequest = vi.fn(async () => {
      createCursorCalls += 1;
      if (createCursorCalls === 1) throw timeout;
      return page(8, [{ id: 'retried' }], false);
    });
    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    await expect(iter.next()).rejects.toBe(timeout);
    await expect(iter.next()).resolves.toEqual({ done: false, value: { id: 'retried' } });
    expect(createCursorCalls).toBe(2);
  });

  it('retries a definite create_cursor refusal without claiming uncertainty', async () => {
    const refused = new ShamirDbError('cursor_limit_exceeded', 'cursor limit exceeded');
    let createCursorCalls = 0;
    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      if ((req as { op: string }).op !== 'create_cursor') throw new Error('unexpected request');
      createCursorCalls += 1;
      if (createCursorCalls === 1) throw refused;
      return page(9, [{ id: 'retried' }], false);
    });
    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    await expect(iter.next()).rejects.toBe(refused);
    await expect(iter.next()).resolves.toEqual({ done: false, value: { id: 'retried' } });
    await expect(iter.next()).resolves.toEqual({ done: true, value: undefined });
    await expect(iter.close()).resolves.toBeUndefined();
    expect(refused.unknownOutcome).toBeUndefined();
    expect(createCursorCalls).toBe(2);
  });

  it('close() before next() queues ahead of next() without creating a cursor', async () => {
    const sendRequest: SendCursorRequest = vi.fn(async () => page(1, [], false));
    const iter = new CursorIterator(sendRequest, 'app', query, 10);
    const closing = iter.close();
    const next = iter.next();
    await closing;
    await expect(next).resolves.toEqual({ done: true, value: undefined });
    expect(sendRequest).not.toHaveBeenCalled();
  });

  it('next(); close(); next() cancels after a held create reply', async () => {
    let resolveCreate!: (response: Record<string, unknown>) => void;
    const operations: string[] = [];
    const sendRequest: SendCursorRequest = vi.fn((req: object) => {
      const op = (req as { op: string }).op;
      operations.push(op);
      if (op === 'create_cursor') {
        return new Promise<Record<string, unknown>>(resolve => { resolveCreate = resolve; });
      }
      if (op === 'cancel_cursor') return Promise.resolve({ kind: 'cursor_closed' });
      throw new Error(`unexpected op in test: ${op}`);
    });
    const iter = new CursorIterator(sendRequest, 'app', query, 10);
    const first = iter.next();
    const closing = iter.close();
    const last = iter.next();
    await Promise.resolve();
    await Promise.resolve();
    expect(operations).toEqual(['create_cursor']);
    resolveCreate(page(7, [{ id: 'a' }], true));
    await expect(first).resolves.toMatchObject({ done: false });
    await closing;
    await expect(last).resolves.toEqual({ done: true, value: undefined });
    expect(operations).toEqual(['create_cursor', 'cancel_cursor']);
  });

  it('explicit close reports cancel failure and can retry', async () => {
    let cancelCalls = 0;
    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      const op = (req as { op: string }).op;
      if (op === 'create_cursor') return page(7, [{ id: 'a' }], true);
      if (op === 'cancel_cursor') {
        cancelCalls += 1;
        if (cancelCalls === 1) throw new Error('cancel failed');
        return { kind: 'cursor_closed' };
      }
      throw new Error(`unexpected op in test: ${op}`);
    });
    const iter = new CursorIterator(sendRequest, 'app', query, 10);
    await expect(iter.next()).resolves.toMatchObject({ done: false });

    await expect(iter.close()).rejects.toThrow('cancel failed');
    await expect(iter.close()).resolves.toBeUndefined();
    expect(cancelCalls).toBe(2);
  });

  // Both "the server does not know this cursor" codes must end the close
  // story the same way: the confirmed absence resolves the ambiguity of the
  // earlier lost reply, so a repeated close sends nothing and warns nothing.
  it.each(['cursor_not_found', 'cursor_expired'])(
    'after a lost fetch, close sends one cancel; a server-unknown cursor (%s) closes quietly and idempotently',
    async (code) => {
      const lostFetch = new ShamirTimeoutError('request', 100, true);
      let cancelCalls = 0;
      const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
        const op = (req as { op: string }).op;
        if (op === 'create_cursor') return page(7, [], true);
        if (op === 'fetch_next') throw lostFetch;
        if (op === 'cancel_cursor') {
          cancelCalls += 1;
          throw new ShamirDbError(code, 'the server does not know this cursor');
        }
        throw new Error(`unexpected op in test: ${op}`);
      });
      const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
      try {
        const iter = new CursorIterator(sendRequest, 'app', query, 10);

        // Open the cursor; the empty first page (has_more) makes this same
        // next() issue the follow-up fetch, whose reply is lost (unknown
        // outcome): the server position is unknown from here on.
        await expect(iter.next()).rejects.toBe(lostFetch);
        expect(lostFetch.unknownOutcome).toBe(true);

        // The cursor id is still known, so the first close cancels it once;
        // the server answers that it does not know the cursor, which settles
        // the iterator without throwing.
        await expect(iter.close()).resolves.toBeUndefined();
        expect(cancelCalls).toBe(1);

        // A repeated close is quiet and idempotent: no second cancel, no
        // warning, no rethrow of the remembered lost reply.
        await expect(iter.close()).resolves.toBeUndefined();
        expect(cancelCalls).toBe(1);
        expect(warnSpy).not.toHaveBeenCalled();
        expect(sendRequest).toHaveBeenCalledTimes(3);
      } finally {
        warnSpy.mockRestore();
      }
    },
  );

  it('terminate() ignores a late held fetch page', async () => {
    let resolveFetch!: (response: Record<string, unknown>) => void;
    const operations: string[] = [];
    const sendRequest: SendCursorRequest = vi.fn((req: object) => {
      const op = (req as { op: string }).op;
      operations.push(op);
      if (op === 'create_cursor') return Promise.resolve(page(8, [{ id: 'first' }], true));
      if (op === 'fetch_next') return new Promise<Record<string, unknown>>(resolve => { resolveFetch = resolve; });
      throw new Error(`unexpected op in test: ${op}`);
    });
    const iter = new CursorIterator(sendRequest, 'app', query, 10);
    await iter.next();
    const pending = iter.next();
    await Promise.resolve();
    iter.terminate();
    resolveFetch(page(8, [{ id: 'late' }], true));
    await expect(pending).resolves.toEqual({ done: true, value: undefined });
    await expect(iter.next()).resolves.toEqual({ done: true, value: undefined });
    expect(operations).toEqual(['create_cursor', 'fetch_next']);
  });

  it('processes many overlapping next() calls in order without racing create_cursor', async () => {
    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') {
        return page(1, [{ v: 0 }, { v: 1 }, { v: 2 }], false);
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    const results = await Promise.all([iter.next(), iter.next(), iter.next(), iter.next()]);

    expect(results[0]).toEqual({ done: false, value: { v: 0 } });
    expect(results[1]).toEqual({ done: false, value: { v: 1 } });
    expect(results[2]).toEqual({ done: false, value: { v: 2 } });
    expect(results[3]).toEqual({ done: true, value: undefined });

    const createCursorCalls = (sendRequest as ReturnType<typeof vi.fn>).mock.calls.filter(
      (call: unknown[]) => (call[0] as { op: string }).op === 'create_cursor',
    ).length;
    expect(createCursorCalls).toBe(1);
  });

  // -------------------------------------------------------------------
  // R-10: `.return()` must not throw on an unexpected response kind.
  // -------------------------------------------------------------------

  it('return() does not throw on an unexpected cancel_cursor response kind', async () => {
    let cancelCalls = 0;
    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') {
        return page(7, [{ id: 'a' }], true);
      }
      if (r.op === 'cancel_cursor') {
        cancelCalls += 1;
        // First cancel: malformed/unexpected response kind; the retry succeeds.
        return cancelCalls === 1 ? { kind: 'something_else' } : { kind: 'cursor_closed' };
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    try {
      const iter = new CursorIterator(sendRequest, 'app', query, 10);
      await iter.next(); // opens the cursor

      const result = await iter.return();

      expect(result).toEqual({ done: true, value: undefined });
      expect(warnSpy).toHaveBeenCalled();
      // The implicit path retained the retry flag: the explicit close retries
      // the cancel, succeeds, and no further requests are sent afterwards.
      await expect(iter.close()).resolves.toBeUndefined();
      expect(cancelCalls).toBe(2);
      const cancelRequests = (sendRequest as ReturnType<typeof vi.fn>).mock.calls.filter(
        (call: unknown[]) => (call[0] as { op: string }).op === 'cancel_cursor',
      );
      expect(cancelRequests.length).toBe(2);
      await expect(iter.close()).resolves.toBeUndefined();
      expect(cancelCalls).toBe(2);
    } finally {
      warnSpy.mockRestore();
    }
  });

  it('return() does not throw when the cancel_cursor request itself rejects', async () => {
    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') {
        return page(7, [{ id: 'a' }], true);
      }
      if (r.op === 'cancel_cursor') {
        throw new Error('network error');
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    try {
      const iter = new CursorIterator(sendRequest, 'app', query, 10);
      await iter.next();

      await expect(iter.return()).resolves.toEqual({ done: true, value: undefined });
      expect(warnSpy).toHaveBeenCalled();
    } finally {
      warnSpy.mockRestore();
    }
  });

  // -------------------------------------------------------------------
  // N-9 (CR-D5, #786): return() must serialize behind an in-flight next()
  // so a late-resolving fetch_next cannot repopulate the buffer AFTER
  // return() already cleared it (manual-driving overlap — `for await...of`
  // never overlaps a next() with a return() this way).
  // -------------------------------------------------------------------

  it('return() overlapping an in-flight next() does not let the buffer get repopulated', async () => {
    let resolveFetchNext!: (v: Record<string, unknown>) => void;

    const sendRequest: SendCursorRequest = vi.fn((req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') {
        // has_more: true so a follow-up next() issues a real fetch_next
        // round-trip that we can hold open.
        return Promise.resolve(page(7, [{ id: 'a' }], true));
      }
      if (r.op === 'fetch_next') {
        return new Promise((resolve) => {
          resolveFetchNext = resolve;
        });
      }
      if (r.op === 'cancel_cursor') {
        return Promise.resolve({ kind: 'cursor_closed' });
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    // Drain the first (already-buffered) record so the SECOND next() call
    // below is the one that actually reaches out for fetch_next.
    const first = await iter.next();
    expect(first).toEqual({ done: false, value: { id: 'a' } });

    // Fire an overlapping next() (issues fetch_next, held open above) and
    // return() BEFORE that fetch_next round-trip resolves — the manual-
    // driving race this task closes.
    const nextPromise = iter.next();
    const returnPromise = iter.return();

    // `next()` chains its work onto `pending` (see cursor-iterator.ts's doc
    // comment), so `doNext()` — and its `sendRequest(fetch_next)` call —
    // runs as a microtask rather than synchronously inside `next()` itself.
    // Flush the microtask queue so `resolveFetchNext` is actually assigned
    // before we call it.
    await Promise.resolve();
    await Promise.resolve();

    // Let the in-flight fetch_next resolve with a NEW page — if return()'s
    // cleanup ran before this, the buffer would be repopulated with these
    // rows right after return() supposedly cleared it.
    resolveFetchNext(page(7, [{ id: 'late' }], false));

    const nextResult = await nextPromise;
    const returnResult = await returnPromise;

    // The queued next() still resolves with the in-flight page's data (it
    // was already promised to the caller before return() ran) — return()
    // does not retroactively cancel a next() call that already started.
    expect(nextResult).toEqual({ done: false, value: { id: 'late' } });
    expect(returnResult).toEqual({ done: true, value: undefined });

    // The core guarantee: once return() has SETTLED, the buffer must be
    // empty and the iterator done — the late fetch_next resolution must not
    // have left anything behind for a LATER next() call to hand out.
    const afterReturn = await iter.next();
    expect(afterReturn).toEqual({ done: true, value: undefined });

    // cancel_cursor must actually have been sent — return() didn't skip its
    // own work despite the overlap.
    const cancelCalls = (sendRequest as ReturnType<typeof vi.fn>).mock.calls.filter(
      (call: unknown[]) => (call[0] as { op: string }).op === 'cancel_cursor',
    );
    expect(cancelCalls.length).toBe(1);
  });

  // -------------------------------------------------------------------
  // P-5 (TS): repeated-empty-page loop (not recursion) + index-based
  // buffer reads still return records in order.
  // -------------------------------------------------------------------

  it('proceeds past multiple consecutive empty-but-has_more pages without stack overflow', async () => {
    let call = 0;
    const EMPTY_PAGES = 5000; // enough to blow a naive recursive stack.

    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') {
        call += 1;
        return page(1, [], true);
      }
      if (r.op === 'fetch_next') {
        call += 1;
        if (call <= EMPTY_PAGES) {
          return page(1, [], true);
        }
        return page(1, [{ v: 'final' }], false);
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const iter = new CursorIterator(sendRequest, 'app', query, 10);

    const result = await iter.next();
    expect(result).toEqual({ done: false, value: { v: 'final' } });
  });

  it('returns records in order after the shift-to-index buffer change, across multiple pages', async () => {
    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') {
        return page(1, [{ v: 0 }, { v: 1 }, { v: 2 }], true);
      }
      if (r.op === 'fetch_next') {
        return page(1, [{ v: 3 }, { v: 4 }], false);
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const iter = new CursorIterator(sendRequest, 'app', query, 3);

    const collected: unknown[] = [];
    for (let i = 0; i < 5; i++) {
      const r = await iter.next();
      expect(r.done).toBe(false);
      collected.push((r.value as { v: number }).v);
    }
    const last = await iter.next();
    expect(last.done).toBe(true);

    expect(collected).toEqual([0, 1, 2, 3, 4]);
  });

  // M1: cursor_not_found (41) is its own kind, distinct from cursor_expired (34).
  it('discards the cursor handle after cursor_not_found and propagates the typed error', async () => {
    let fetchCalls = 0;
    const sendRequest: SendCursorRequest = vi.fn(async (req: object) => {
      const r = req as { op: string };
      if (r.op === 'create_cursor') return page(7, [{ id: 'a' }], true);
      if (r.op === 'fetch_next') {
        fetchCalls += 1;
        throw new ShamirDbError('cursor_not_found', 'Cursor not found');
      }
      throw new Error(`unexpected op in test: ${r.op}`);
    });

    const iter = new CursorIterator(sendRequest, 'app', query, 10);
    await expect(iter.next()).resolves.toEqual({ done: false, value: { id: 'a' } });
    await expect(iter.next()).rejects.toMatchObject({ code: 'cursor_not_found', retryable: false });
    expect(iter.cursorId).toBeUndefined();
    await expect(iter.next()).resolves.toEqual({ done: true, value: undefined });
    expect(fetchCalls).toBe(1);
  });
});
