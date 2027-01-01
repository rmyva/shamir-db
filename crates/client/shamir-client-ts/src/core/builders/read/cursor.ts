/**
 * Cursor lifecycle request constructors (FG-5a) — `createCursor` /
 * `fetchNext` / `cancelCursor`.
 *
 * These build top-level `DbRequest` wire objects (the same tier as
 * `{ op: 'ping' }` / `{ op: 'tx_begin', ... }`, which `ShamirClient` in
 * `../client.ts` constructs inline) — NOT batch entries, since there is no
 * `BatchOp` for a cursor op. `CreateCursor` embeds a `ReadQuery` (accept a
 * `Query` builder instance or a raw wire object, same convenience `Batch.add`
 * already offers); `FetchNext`/`CancelCursor` only need an existing cursor's
 * opaque id, so they take no query at all.
 *
 * Kept out of `../client.ts` deliberately: wiring these into a live
 * connection (an ergonomic streaming `Db` method / async iterator) is FG-5d,
 * a separate follow-up. This module only produces the wire shapes.
 *
 * PLATFORM-AGNOSTIC.
 */

import { CURRENT_QUERY_LANG_VERSION } from '../../protocol/scram.js';
import type { ReadQuery } from '../../types/read/query.js';
import type {
  CreateCursorRequest,
  FetchNextRequest,
  CancelCursorRequest,
  CursorId,
} from '../../types/read/cursor.js';

/** Why a cursor takes no page of its query: the text of the server (`Pagination::REFUSED_ON_A_CURSOR`). */
const PAGE_ON_A_CURSOR =
  'a cursor gives all rows, page by page: its query has no limit, offset, page or after';

/** Something that has a `.build()` method returning a `ReadQuery`. */
interface QueryBuildable {
  build(): ReadQuery;
}

/** Resolve a `Query` builder instance or a raw `ReadQuery` object. */
function resolveReadQuery(query: ReadQuery | QueryBuildable): ReadQuery {
  return typeof (query as Partial<QueryBuildable>).build === 'function'
    ? (query as QueryBuildable).build()
    : (query as ReadQuery);
}

/**
 * Build a `DbRequest::CreateCursor` — opens a server-side cursor over
 * `query` on database `db`, with `pageSize` bounding the first (and, by
 * default, every subsequent) page.
 *
 * `query` may be a `Query` builder instance (`.build()` is called
 * automatically) or a raw `ReadQuery` wire object. One with `limit()`,
 * `offset()`, `page()` or `after()` throws: the server refuses it.
 */
export function createCursor(
  db: string,
  query: ReadQuery | QueryBuildable,
  pageSize: number,
): CreateCursorRequest {
  const read = resolveReadQuery(query);
  if (read.pagination !== undefined) throw new Error(PAGE_ON_A_CURSOR);
  return {
    op: 'create_cursor',
    query_version: CURRENT_QUERY_LANG_VERSION,
    db,
    query: read,
    page_size: pageSize,
  };
}

/**
 * Build a `DbRequest::FetchNext` — fetch the next page from an already-open
 * cursor. `pageSize` may differ from the size used at `createCursor` time or
 * any prior `fetchNext` call (explicit per-call backpressure); omit it (or
 * pass `undefined`) to fall back to the cursor's stored `createCursor`-time
 * default (CR-B3, #769). `page_size` is only included in the returned
 * object when `pageSize` is defined — never emitted as `page_size:
 * undefined` — mirroring the conditional-assignment convention every other
 * optional wire field in this crate's builders already uses (e.g.
 * `ddl.ts`'s `opts?.field !== undefined` checks).
 */
export function fetchNext(cursorId: CursorId, pageSize?: number): FetchNextRequest {
  const req: FetchNextRequest = {
    op: 'fetch_next',
    cursor_id: cursorId,
  };
  if (pageSize !== undefined) req.page_size = pageSize;
  return req;
}

/**
 * Build a `DbRequest::CancelCursor` — explicitly close an open cursor.
 * Idempotent: canceling an unknown or already-closed cursor is not an error
 * on the wire (see `CURSORS.md`).
 */
export function cancelCursor(cursorId: CursorId): CancelCursorRequest {
  return {
    op: 'cancel_cursor',
    cursor_id: cursorId,
  };
}
