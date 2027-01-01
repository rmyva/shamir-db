# Server-Side Cursors — Wire Format v1 (FG-5a)

> Status: v1, backed by REAL engine/session state (FG-5b shipped). A cursor is
> pinned to an MVCC snapshot at `CreateCursor` time and pages through results via
> keyset-style (or row-count-offset, when there's no simple single-column `ORDER
> BY`) bookmarking; `FetchNext` re-runs the pinned-snapshot read with an advancing
> bookmark rather than holding a live engine stream open across round-trips. Only
> `Temporal::Latest` queries may open a cursor — `AsOf`/`History` are rejected
> outright with `cursor_temporal_not_supported` (§6), not silently downgraded. A
> per-session open-cursor cap and an idle-timeout reaper are both enforced (§1,
> §2). Wave A hardening (ACL checks on open/fetch, no leaked registration of an
> already-exhausted first page, `page_size` validation, byte-budget + per-page
> size-cap coverage, and a tie-safe keyset bookmark for duplicate `ORDER BY`
> values) has also landed — see §6 and the R-6 cost-model note below for what has
> NOT yet landed. CR-D2 (#783): a keyset-eligible `ORDER BY` column containing a
> `Null`/missing value is now detected at `CreateCursor` time and the WHOLE
> cursor falls back to row-count-offset pagination instead — see §1.1. W-2/W-3
> (#789): the SAME class of gap for `Bin`/`List`/`Dec`/`Big` `ORDER BY` values is
> now also closed (a per-bookmark check, not a create-time probe) — see §1.1.
> F-1 (#792): the residual "mixed `QueryValue` type in one column" gap is now
> CLOSED for `ORDER BY` columns with a schema-enforced `Int`/`Bool`/`String`/
> `Bin` type (a schema-typed scalar column is provably homogeneous by
> construction); it remains open, by design, for schemaless columns of those
> same value-shapes. `NaN` in an `F64` column remains open too, but an `F64`
> column — schema-typed or not — never attempts keyset mode at all anymore, so
> neither residual gap can silently drop or duplicate a row — see §1.1 and
> `KNOWN_LIMITATIONS.md` §6.

---

## 1. Overview

`QueryResult` (see `OPTIMISTIC_CONCURRENCY.md` / `read/query_result.rs`) materializes
an entire result set into a `Vec` — both ends of the wire hold the full set in memory.
Server-side cursors let a client page through a large result set without either side
ever holding more than one page at a time.

A cursor's lifecycle is three request/response pairs:

1. **Create** — `CreateCursor` opens a cursor over a `ReadQuery` and returns the
   first page.
2. **Fetch-next** (repeatable) — `FetchNext` returns the next page, as many times
   as needed until `has_more == false`.
3. **Close** — either explicit (`CancelCursor`, client-initiated) or implicit
   (server-side idle-timeout eviction — enforced today, see below).

```
client                                              server
  │  CreateCursor{ db, query, page_size }             │
  │ ─────────────────────────────────────────────────►│
  │                                                    │── mint cursor_id ──┐
  │  CursorPage{ cursor_id, page, has_more }           │                    │
  │◄───────────────────────────────────────────────── │◄───────────────────┘
  │                                                    │
  │  FetchNext{ cursor_id, page_size? }  (repeatable)  │
  │ ─────────────────────────────────────────────────►│
  │  CursorPage{ cursor_id, page, has_more }           │
  │◄───────────────────────────────────────────────── │
  │           ...                                     │
  │  CancelCursor{ cursor_id }        (explicit close) │
  │ ─────────────────────────────────────────────────►│
  │  CursorClosed{ cursor_id }                         │
  │◄───────────────────────────────────────────────── │
```

Idle-timeout eviction (implicit close with no client-initiated request) is enforced
by a background reaper task (`crates/server/shamir-server/src/engine/cursor_registry`,
`spawn_reaper_task`): a cursor older than `security.cursors.max_lifetime_secs` (default 600), or
idle longer than `security.cursors.idle_timeout_secs`
(default 60s) is evicted on the next sweep (default interval 5s), releasing its
pinned MVCC snapshot. A `FetchNext` racing the reaper against a just-evicted cursor
gets the wire-distinguishable `cursor_expired` (§6), not `cursor_not_found`.

**Cost model — cursors reduce wire/client memory, not server-side per-page execution
cost.** Each `FetchNext` re-executes a full pinned-version table scan server-side to
reach the next page: the underlying `AsOf` read path enumerates the table's current
id set, individually looks up each matched id at the pinned version, and — when the
query has an `ORDER BY` (the normal cursor case) — sorts the entire matched set
before slicing off one page. The cost model is therefore **O(table) per page, not
O(page_size)**, and server-side peak memory for a single page's execution is
approximately the size of the FULL matching set, not just that page. This matters
for a consumer deciding between a cursor and a single large `Read` with
`max_result_size_bytes` headroom: a cursor bounds wire/client-side memory across
many round-trips, but it does not make any individual `FetchNext` cheaper or
lighter on the server than the equivalent one-shot read over the same data.

A cursor belongs to the table its name held at `CreateCursor`. Once that table
is dropped or renamed, the next `FetchNext` answers `unknown_table` and closes
the cursor, also when another table holds the name by then.

### 1.1. Keyset pagination mode: data-dependent fallback and residual limitations

A cursor over a query with a single, simple (top-level-field) `ORDER BY` column
pages via a **keyset boundary-filter bookmark** (`field >= last_seen_value`, ASC —
`<=`, DESC) for lower per-page memory pressure than the row-count-offset
alternative. Whether that scheme is SAFE for a given column is a property of the
column's **data**, not the query's shape — this section documents what the server
checks (and does not check) before committing to keyset mode.

- **`Null` / missing `ORDER BY` value (CLOSED, CR-D2 #783):** a `Null` or
  entirely-absent value in the `ORDER BY` column cannot be proven `>=`/`<=`
  anything, so a naive keyset boundary filter silently excludes that row from
  every page after the first — the cursor would report a clean `has_more: false`
  having silently dropped it. The server closes this unconditionally: at
  `CreateCursor` time, once the query is otherwise keyset-eligible, it runs ONE
  additional cheap `WHERE <order_by_field> IS NULL LIMIT 1` existence check
  against the SAME pinned snapshot the first page reads. If that probe finds ANY
  row, the WHOLE cursor is pinned to row-count-offset pagination from creation —
  before the first page is even fetched — so a null-containing `ORDER BY` column
  can never reach the keyset boundary-filter bug. This is purely a server-side,
  data-dependent decision: **a client cannot request or predict which mode a
  given cursor will use**, and the two modes have different cost profiles (the
  offset fallback re-scans from a row-count position each `FetchNext` rather than
  seeking via the boundary filter) — a consumer building strict cost expectations
  around "my `ORDER BY` column is simple, so this must be keyset-mode" should not
  assume that holds once the column's data can contain nulls.
- **`Bin`/`List`/`Dec`/`Big` `ORDER BY` value (CLOSED, W-2/W-3 #789):** two
  related gaps, both now closed by the SAME "treat as unsafe, fall back to the
  existing no-seek-key safety net" mechanism, checked per-bookmark (not a
  create-time probe like the `Null` case above, since this is a per-VALUE
  property, not a per-column one):
  - `Dec`/`Big` values have no `FilterValue` equivalent at all, so the keyset
    boundary filter could not even be BUILT from one — before this fix, this
    surfaced as a hard error on the second and later `FetchNext` calls ("cursor:
    keyset seek key has no comparable filter form"), even though `Dec`/`Big`
    values are perfectly comparable by the engine otherwise.
  - `Bin`/`List` values DO convert to a `FilterValue` (so a boundary filter
    LOOKS valid), but the engine's `compare_values` has no comparison arm for
    them — the filter could never match any row, silently dropping every
    subsequent page (the exact CR-D2 failure shape). `ORDER BY` itself sorts
    `Bin` by its bytes; `List` values land in the unsortable bucket preserved in
    insertion order. Neither can be a keyset seek value, and a schema-typed
    `Bin` column is refused keyset mode already at `CreateCursor`.
  - Either shape is now detected the moment a candidate bookmark value is
    extracted (both at `CreateCursor`'s first-page bookmark and at each
    `FetchNext`'s bookmark refresh) and treated exactly like the pre-existing
    "no seek_key" case: the cursor degrades to the row-count-offset bookmark
    for that call, the same documented, degraded-but-correct behavior CR-A4's
    safety net already provides. See
    `crates/server/shamir-server/src/engine/db_handler/cursor_handlers`'s `safe_seek_key`.
- **Mixed-`QueryValue`-type `ORDER BY` column (CLOSED for schema-typed scalar
  columns, F-1 #792; STILL OPEN for schemaless columns):** a column holding
  more than one `QueryValue` variant (e.g. some rows `Int`, some `Str`) makes
  the boundary comparison unresolvable for the "other" type's rows, silently
  dropping them once the scan passes page 1 — the same failure shape as the
  `Null` case, but with no cheap runtime probe available (unlike `Null`, there
  is no "does this field ever hold a second type" filter primitive; detecting
  it would need either a new filter primitive or a full scan). Instead of a
  runtime probe, the server gates keyset eligibility on the table's **schema**
  when one is bound: at `CreateCursor` time, if the `ORDER BY` column has a
  schema-enforced, fixed, non-container scalar type (`Int`, `Bool` or `String`;
  `Bin` is excluded, see above), every row satisfying that schema is provably homogeneous by
  construction — mixed-type is impossible — so keyset mode is safe from this
  angle. A column with no schema-enforced scalar type (schemaless documents,
  `Any`-typed fields, multiple bound schemas that disagree on the type for the
  column, or no schema validator bound to the table at all) is NOT eligible
  for keyset mode and unconditionally falls back to row-count-offset
  pagination — the conservative default for the common schemaless-document
  case. This check is a pure metadata check (no read/scan) and runs BEFORE the
  `Null`-value existence probe described above, short-circuiting the whole
  keyset attempt (including that probe's real snapshot read) for ineligible
  columns.
- **`NaN` in an `F64` `ORDER BY` column (STILL OPEN — mitigated, not closed):**
  `NaN`'s `partial_cmp` always returns `None`, so the boundary comparison is
  unresolvable for a `NaN` row the same way — and `NaN` also breaks the
  keyset tie-run counter's equality check (`f64`'s `PartialEq` on `NaN` is
  always `false`). Schema enforcement does NOT close this: the schema
  validator's `F64` type check does not reject `NaN`, so even a
  schema-declared `F64` field can still hold one. F-1 (#792) therefore
  excludes `F64` (along with `Dec`/`Big`/containers/`Any`) from the
  schema-typed-scalar gate's accepted `TypeTag` set entirely — an `F64` `ORDER
  BY` column, schema-typed or not, can no longer reach keyset mode at all.
  This does not fix NaN detection (a real fix needs a new NaN-detection
  primitive or constraint, explicitly out of scope here), but it does mean the
  column always paginates via row-count-offset instead — no keyset attempt is
  ever made, so the "silent loss" framing from the previous revision of this
  document no longer applies to `F64` columns; they simply never reach the
  code path that could lose or duplicate a row this way. **W-7 (#789)'s
  keyset→offset mid-scroll duplicate-row interaction is therefore also moot
  for `F64`/mixed-type-excluded columns** — they never enter keyset mode to
  begin with, so there is no keyset-then-offset transition for `state.offset`
  to undercount across. Offset-mode pagination has its own, separate,
  already-documented and accepted duplicate-row tradeoff under concurrent
  writes (unrelated to this mechanism) — see the cost-model note above.

## 2. `CreateCursor`

The SDK exposes cursor creation through its named API; on the wire it uses only the numeric encoding specified by the `DbRequest` entries in [wire-dictionary.json](wire-dictionary.json). SDK consumers do not construct numeric maps. Query construction uses the SDK query builder. The dictionary is authoritative for variant and field ids.

| Field           | Type        | Required | Default                       | Description                                                             |
|-----------------|-------------|----------|--------------------------------|---------------------------------------------------------------------------|
| `query_version` | `u32`       | no       | `CURRENT_QUERY_LANG_VERSION`   | Same query-language version negotiation as `Execute`/`TxBegin`.           |
| `db`            | `string`    | yes      | —                              | Target database name.                                                     |
| `query`         | `ReadQuery` | yes      | —                              | The read query to page through — the SAME shape a batch `Read` op uses.   |
| `page_size`     | `u32`       | yes      | —                              | Records per page for this call, and the default for subsequent `FetchNext` calls that don't override it. |

**The query has no page of its own.** A cursor gives all rows of its query, page by
page. A query with a `limit`, `offset`, `page` or `after` is refused with
`validation`, in the numeric and in the named form alike; the clients refuse it
before anything is sent. `page_size` sets the size of a page. To stop earlier,
close the cursor (§4).

On success the server replies with the first page as `CursorPage` (§4). Rejections
(query-language version mismatch, unknown db, permission, per-session cursor cap —
enforced via `security.cursors.max_cursors_per_session`, default 16) surface through
numeric `DbResponse::Error`.

---

## 3. `FetchNext`

The SDK encodes `FetchNext` using its numeric `DbRequest` variant and field ids from [wire-dictionary.json](wire-dictionary.json); the named API remains what SDK consumers use. `page_size` is optional: when omitted, the server uses the size supplied at `CreateCursor` time. The `cursor_id` and optional `page_size` positions are defined by the dictionary.

| Field       | Type             | Required | Description                                                                 |
|-------------|------------------|----------|------------------------------------------------------------------------------|
| `cursor_id` | `u64`            | yes      | The cursor minted by `CreateCursor`.                                        |
| `page_size` | `u32` (optional) | no       | Records for THIS page — when present, may differ from `CreateCursor`'s or any prior `FetchNext`'s `page_size` (client-controlled per-call backpressure). When ABSENT, the server falls back to the `page_size` given at `CreateCursor` time (that call's own field doubles as every subsequent omitted-`FetchNext`'s default — see §2). |

On success the server replies with the next page as `CursorPage` (§4). Fetching an
unknown cursor id → `cursor_not_found` (§5); fetching an idle-timeout-evicted cursor
→ `cursor_expired` (§5) — the two are wire-distinguishable so a client can
tell "that id was never valid" apart from "you waited too long".

---

## 4. `CancelCursor`

The SDK encodes `CancelCursor` using its numeric `DbRequest` variant and field ids from [wire-dictionary.json](wire-dictionary.json); SDK consumers continue to use the named API. The dictionary defines the `cursor_id` field position.

| Field       | Type  | Required | Description                          |
|-------------|-------|----------|---------------------------------------|
| `cursor_id` | `u64` | yes      | The cursor to close.                  |

**Idempotent.** Canceling an unknown or already-closed cursor is NOT an error — the
server replies with the same `CursorClosed` envelope either way (mirrors
`UnsubscribeOp`'s idempotency in `SUBSCRIPTIONS.md` §12).

---

## 5. Responses

The response variants described here are encoded on the numeric-only database wire. Variant ids and field positions are defined by [wire-dictionary.json](wire-dictionary.json); the SDK maps these to named APIs for consumers.

### 5.1. `CursorPage`

The response variants described here are encoded on the numeric-only database wire. Variant ids and field positions are defined by [wire-dictionary.json](wire-dictionary.json); the SDK maps these to named APIs for consumers.

| Field       | Type          | Description                                                                 |
|-------------|---------------|-------------------------------------------------------------------------------|
| `cursor_id` | `u64`         | The cursor this page belongs to.                                             |
| `page`      | `QueryResult` | This page's records/stats — the SAME shape a regular read result uses (`read/query_result.rs`); no duplicated `records`/`stats` schema. Its `pagination` describes this page: the requested `page_size`, `has_next` equal to `has_more`, and `has_prev` false on the first page only. With `count_total`, `total_count` is the count of the entire matching query on every page, not just rows remaining after that page. |
| `has_more`  | `bool`        | `true` if a further `FetchNext` will return at least one more record; `false` when this was the last page (the server has already released the cursor). |

### 5.2. `CursorClosed`

| Field       | Type  | Description                                     |
|-------------|-------|--------------------------------------------------|
| `cursor_id` | `u64` | The cursor id that is now (or already was) closed. |

---

## 6. Errors

`BatchError` variants are encoded in the numeric `DbResponse::Error` form; ids/fields are in the dictionary. The code values listed below are decoded SDK-level values.

| Code                        | Condition                                                                                          |
|------------------------------|------------------------------------------------------------------------------------------------------|
| `dictionary_mismatch`       | The scope incarnation of `CreateCursor` is not the live repository dictionary, or the repository was replaced while the cursor was open (the next `FetchNext` closes it). See the fence in [WIRE_BODY_CODEC.md](WIRE_BODY_CODEC.md#repository-dictionary-fence-normative). |
| `validation`                | `CreateCursor` rejected because the query has a `limit`, `offset`, `page` or `after` (§2) or `explain`, or is too large to be kept. |
| `cursor_not_found`          | `FetchNext` against a cursor id the server never issued (`CancelCursor` is idempotent instead — see §4). |
| `cursor_expired`            | `FetchNext` against a cursor the server evicted after an idle-timeout. Wire-distinguishable from `cursor_not_found` via a short-lived server-side tombstone. |
| `cursor_limit_exceeded`     | `CreateCursor` rejected because the session already has `security.cursors.max_cursors_per_session` cursors open. |
| `invalid_page_size`         | CR-A3: `CreateCursor`/`FetchNext` rejected because `page_size` was `0` (would loop the client forever — `has_more` never becomes `false`) or above the server's configured `max_cursor_page_size` cap. **Rejected, never silently clamped** — a client that thinks it got `page_size` rows per page but silently got fewer would misinterpret `has_more` semantics. The cursor itself (if any) is untouched by this rejection — a bad `page_size` on one `FetchNext` call does not close or corrupt an otherwise-valid cursor. |
| `cursor_temporal_not_supported` | `CreateCursor` rejected because `query.temporal` was not `Temporal::Latest`. `AsOf`/`History` cursors are out of scope (see the status blockquote above) — rejected outright, never silently downgraded to `Latest`. |
| `cursor_page_too_large`     | CR-A5: a page's serialized size (measured once per `CreateCursor`/`FetchNext` call) exceeded `security.query_limits.max_result_size_bytes` or, on every connection but mcp-jack, one frame (16 MiB). Rejected outright, same "never silently truncated" discipline as `invalid_page_size` — no budget is acquired and the cursor's bookmark state is left untouched by the rejection, so the client can retry with a smaller `page_size`. A single row that is too long is refused with `page_size` 1 as well: close the cursor and select fewer fields. |
| `cursor_with_version_not_supported` | CR-B5: `CreateCursor` rejected because `query.with_version` was `true`. A cursor's every internal read (both the first page and every `FetchNext`) runs at a pinned `Temporal::AsOf` snapshot, and that read path hard-codes no per-record versions on its result — honoring `with_version` through a cursor would silently produce no versions instead of the real per-record stamps a plain read returns, breaking the optimistic-CAS contour. Rejected outright rather than silently downgraded. |

---

## 7. Out of scope for this document

- **Rust SDK ergonomic streaming** (an async `Stream` wrapper over
  create/fetch-next/cancel) — `Client::stream_cursor`, shipped.
- **TS SDK ergonomic streaming** (an async iterator wrapper) —
  `ShamirClient.streamCursor` / `Db.cursor`, shipped.
- **End-to-end tests** covering idle-timeout, cancel, and per-session cap behavior —
  shipped; see `crates/server/shamir-server/src/engine/db_handler/tests/cursor`
  and `crates/server/shamir-server/src/tests/registry/cursor_registry_tests.rs`.

---

## 8. References

Rust types (wire DTOs):

- `crates/query/shamir-query-types/src/wire/db_message.rs` — `DbRequest::{CreateCursor,
  FetchNext, CancelCursor}`, `DbResponse::{CursorPage, CursorClosed}`.
- `crates/query/shamir-query-types/src/wire/scalars/cursor_id.rs` — `CursorId` (opaque `u64`
  newtype, `#[serde(transparent)]` — round-trips as a bare integer, not a wrapped
  object).
- `crates/query/shamir-query-types/src/ops/batch/core/batch_error.rs` — `BatchError::{CursorNotFound,
  CursorExpired, CursorLimitExceeded, CursorTemporalNotSupported, InvalidPageSize,
  CursorPageTooLarge}`.
- `crates/query/shamir-query-types/src/read/core/results/query_result.rs` — `QueryResult` (reused
  verbatim as `CursorPage.page`).

Server implementation:

- `crates/server/shamir-server/src/engine/db_handler/cursor_handlers` — `ShamirDbHandler::{
  create_cursor, fetch_next, cancel_cursor}`, the real dispatch for all three
  requests (ACL check, registry lookup/registration, pinned-snapshot `AsOf` read,
  byte-budget/size-cap enforcement).
- `crates/server/shamir-server/src/engine/cursor_registry` — `CursorRegistry`/`Cursor`/
  `CursorState`, the per-session cursor table, idle-timeout reaper, and
  `cursor_expired` tombstone mechanism.

Reference client builders (produce the shapes above — see "Query construction —
builder only" in `CLAUDE.md`):

- Rust: `crates/query/shamir-query-builder/src/read/cursor.rs` — `create_cursor`, `fetch_next`,
  `cancel_cursor` free functions (cursor ops are top-level `DbRequest`s, the same
  tier as `TxBegin`/`TxCommit`, not `Batch` entries — see that module's doc comment).
- TypeScript: `crates/client/shamir-client-ts/src/core/builders/read/cursor.ts` — `createCursor`,
  `fetchNext`, `cancelCursor`, also exposed as `Batch.createCursor` / `Batch.fetchNext`
  / `Batch.cancelCursor` static helpers.
