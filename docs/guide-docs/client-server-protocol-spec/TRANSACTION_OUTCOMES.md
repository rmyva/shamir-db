# Transaction outcomes and execution error codes

Reference for current transaction outcome semantics; additive fields must be tolerated by clients. JSON examples below illustrate decoded SDK-level values, not the wire representation. The wire is numeric-only; the SDK maps dictionary ids to named client-facing APIs. Numeric ids and field positions are defined by [wire-dictionary.json](wire-dictionary.json).

## TransactionInfo

Transactional `Execute` returns `BatchResponse.transaction`; `TxExecute` leaves
it absent because the transaction remains open. `TxCommit` returns
`TxCommitted.transaction`, including when the commit outcome is aborted.
The response variant alone is not proof of success: inspect `status`, then
`error` (sources: `crates/engine/shamir-db/src/shamir_db/execute/core/db_tx.rs`,
`crates/engine/shamir-engine/src/query/batch/exec/batch_execute`).

| Field | Contract |
|---|---|
| `tx_id` | Repository transaction identifier. |
| `status` | `"committed"`, `"aborted"`, or `"indeterminate"`. |
| `reason` | Abort diagnostic; omitted when absent and for indeterminate outcomes (`error: "wal_outcome_unknown"`). Usually this is legacy plan-error debug text, not a stable code; `"skip_aborted"` is the literal plan-level exception. Commit-time classification labels may also appear in `reason`; use `abort_code` as the authoritative stable abort code when present. |
| `abort_code` | **Additive, optional** stable code for an abort when available, including `skip_aborted` and commit classifications such as `tx_conflict`, `unique_violation`, `version_conflict`, `table_rename_in_progress`, `wal_retention_exceeded`, `commit_admission_refused`, `wal_requires_reopen`, and `cancelled`. Omitted when the abort has no stable code, and for committed/indeterminate outcomes. |
| `error` | **Additive, optional** published-commit error; omitted when absent. Does not change `status` or set `reason`. |
| `snapshot_version` | Read snapshot version; present for committed outcomes. |
| `commit_version` | Published version for committed outcomes; the ATTEMPTED version (no success claim) for indeterminate outcomes; absent for aborted outcomes. |
| `materialized` | Inline projection outcome, independent of visibility and WAL durability. Neither timeout nor reopen observation changes it. Only meaningful for committed outcomes. |

(Source: `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`.)

The TypeScript and Node clients give `tx_id`, `snapshot_version` and
`commit_version` (and the positions of a pending `visibility`) as a `bigint`,
also when small, and `abort_code` as a `number`; a reply whose `abort_code` exceeds
`Number.MAX_SAFE_INTEGER` is refused as malformed.

### Published commit with a durability error

```json
{
  "tx_id": 7,
  "status": "committed",
  "error": "wal_durability",
  "snapshot_version": 40,
  "commit_version": 41,
  "materialized": true,
  "visibility": { "state": "visible" }
}
```

`wal_durability` means the commit was published despite failed WAL durability.
It is **not an abort** and does not guarantee crash durability. **Never retry
these writes** as if they had failed: reconcile using the returned transaction
and version. `wal_completion` distinguishes written-but-not-durable from
not-written and indeterminate WAL outcomes; the commit pipeline reports
`WalDurability` after publication/materialization, and `into_transaction_info`
retains committed status (source: `crates/engine/shamir-engine/src/tx/commit.rs`).

A later `durability: "synced"` flush is also post-execution. If a transactional
batch already has a `TransactionInfo`, a flush failure does not replace that
known disposition with a batch error. An existing `transaction.error` is
preserved; otherwise the flush diagnostic is attached there. This does not
revise commit status or make a known outcome unknown. Non-transactional batches
have no transaction outcome metadata, so their synced-flush failure propagates
as a batch error.

The TS `db.tx()` helper resolves this committed outcome as a receipt containing
`value`, `transaction` (the entire metadata object), and discriminated
`state: visible | pending` / `visibility`. It does not issue rollback after a
commit attempt, even when acknowledgement is unknown. Inspect the retained
`transaction.error`; a published durability warning never becomes an abort.

`wal_requires_reopen` is different: WAL outcome was indeterminate, the repository
is marked as requiring reopen, and new commits are refused. Stop issuing commits
and reopen/reconcile the repository rather than blindly replaying writes. The
attempted-but-unknown commit is reported as `status: "indeterminate"` with
`error: "wal_outcome_unknown"`, the ATTEMPTED `commit_version` (no success
claim) and the `snapshot_version`, with no claimed materialization or
visibility; an indeterminate status is NOT evidence the
write is absent on disk. WAL replay after reopen decides (CRC-valid frame =
committed at that version; missing/torn = never written); clients reconcile by reading, never
auto-retry (source: `crates/engine/shamir-engine/src/tx/commit.rs`, `wal_completion`
and the commit-entry reopen gates). A `wal_requires_reopen` refusal BEFORE
admission (repository already stopped, nothing queued) is `status: "aborted"`.

`wal_retention_exceeded` is a transient admission refusal, not a durability
outcome: the commit was refused before admission because the retained sealed
WAL exceeds `durability.wal_retention_max_bytes` under mode
`on_wal_retention_exceeded: refuse_writes`. The refusal clears by itself once
the drainer truncates the WAL back under the cap; a retried commit then
succeeds. Nothing was published — retry the same writes (new transaction)
after the retention gate releases.

## Typed batch options (query v5)

The current wire options are typed fields: `durability` accepts `buffered` or
`synced`; `index_visibility` accepts `sync` or `async`; `isolation` accepts
`snapshot`, `serializable`, or `pessimistic`. The `pessimistic` value selects
pessimistic locking (level 3); only the string alias `level3` is obsolete and
must be replaced by `pessimistic`.

`abort_on_skip` is an opt-in entry field accepted only under a single-call
transactional batch. A non-transactional root (including one with the flag in a
nested entry) and interactive `TxExecute` are refused before operations run with
code `validation` and message
`abort_on_skip requires a single-call transactional batch`.

The `abort_on_skip` option key is omitted when false and present only
when true. If such an entry would be skipped, the transaction aborts with
`reason: "skip_aborted"` records the literal plan-level skip-abort outcome; it is
not a commit-classification diagnostic. `abort_code` is the machine-readable
stable code when available; do not infer it by parsing `reason`. This outcome is
not retryable without changing the input or condition (see [Commit outcome
reasons and retry decisions](#commit-outcome-reasons-and-retry-decisions)).

The parser rejects unsupported requested query-language versions with
`DbResponse::Error { code: "unsupported_query_version", message: ... }`.
Unknown `BatchRequest` and `CreateRepoOp` keys, invalid enum values, and
malformed request payloads are reported with
`DbResponse::Error { code: "invalid_request", message: <detail> }`. No request
is executed after this validation failure.

Query version **5** is the only accepted query-language version on `Execute`,
`TxBegin`, `TxExecute`, and `TxCommit`. Omitted, v4-and-older, and future
versions return `DbResponse::Error { code: "unsupported_query_version", message:
... }` before database execution or an interactive commit consumes a handle.
The auth handshake version is unchanged.

`BatchRequest.visibility_wait` and `TxCommit.visibility_wait` are optional:

- `{ "mode": "strict" }` means strict settled-prefix acknowledgement.
- `{ "mode": "bounded", "timeout_ms": 0 }` describes an immediate predicate
  check, never infinity. All millisecond values are unsigned u64s. The policy
  validation helper rejects forbidden strict requests and above-cap bounded
  requests without clamping; the server applies `[transactions]` policy before
  admission or writes and reports `visibility_wait_invalid` on rejection.
- Absence selects the configured default (Strict unless the operator selects
  Bounded). `TxExecute` rejects this commit-only override
  (including nested bodies) with `validation`, rather than silently ignoring it.

Bounded is supported on TxCommit, explicit Execute, and implicit DML batches,
including nested Batch/ForEach bodies and multi-repository execution. Startup
accepts `visibility_ack_mode = "bounded"`; the default remains Strict. Query v5
gating and recursive caps/Strict permissions still apply before writes.
Receipt-less Call/admin write paths reject Bounded with validation. Nested
commit-only overrides inside an already transactional outer batch remain rejected;
the outer transaction owns its acknowledgement policy.

Implicit writes attach `QueryResult.receipt` using the TransactionInfo shape.
Suppressed write aliases remain present with their receipt, including when
`return_only` excludes them. Nested bodies carry receipts in their existing
per-alias result envelopes; explicit outer transactions retain top-level metadata.
Pending remains a committed write, not a query failure.

A dependent read does not run after an observed Pending write in the same
repository or on a DAG dependency. Its alias has `skipped: true`, empty records,
and a typed `value` containing `code: "visibility_dependency_pending"`,
`commit_version`, and `visible_through`. Data-flow consumers of this failure also
stop before execution and retain the failure position. Ordering-only consumers
remain independent. Nested bodies and ForEach iterations share request-owned
pending positions: only dependent reads are suppressed, not unrelated contained
operations. Reconcile the write, then issue the read in a new snapshot.
Same-connection completion order is not a visibility fence.

Every committed `TransactionInfo` includes `visibility`; aborted metadata
omits it. Missing/null committed visibility, visibility on an abort, invalid
state/reason tags, and invalid sampled-prefix arithmetic are malformed, never
inferred to be visible. `is_committed()` remains a commit-decision predicate;
`is_visible()` independently checks committed status and `state: "visible"`.

For numeric wire ids and field positions, use [wire-dictionary.json](wire-dictionary.json). The JSON below illustrates decoded SDK-level transaction metadata, not the wire representation:

```json
{
  "tx_id": 7,
  "status": "committed",
  "snapshot_version": 40,
  "commit_version": 43,
  "materialized": true,
  "error": "wal_durability",
  "visibility": {
    "state": "pending",
    "visible_through": 41,
    "blocking_version": 42,
    "reason": "timeout"
  }
}
```

The other observation is `{ "state": "visible" }`. Pending reasons are
`"timeout"` and `"reopen_required"`. Pending remains committed, with no abort
`reason`; a WAL durability warning is independent and retained. Do not resend
writes on pending. `blocking_version` is exactly `visible_through + 1`, the
first position outside the sampled contiguous settled prefix; it is **not** a
claim that this position is wedged, its owner known, or it is the only obstacle.
Overflow cannot describe a valid pending observation. Visible establishes only
prefix settlement, not stronger WAL durability, materialization or async-index
completion. Pending is a known committed decision, **not a retryable failure**.

#### Acknowledgement budget and reconciliation

The Bounded budget starts only after the inner commit returns a known outcome
(success or a published `wal_durability` warning). Strict waits for W to reach
the commit version; Bounded checks W immediately, waits at most its budget, and
re-samples W at expiry so visibility wins. Reopen before visibility yields
Pending with `reason: "reopen_required"` without changing materialization.
Read-only/no-allocation commits already at their snapshot position are Visible.
Pre-commit aborts keep their `aborted` classification; indeterminate WAL
outcomes are reported as `status: "indeterminate"` with
`error: "wal_outcome_unknown"`, the ATTEMPTED commit version (no success claim) and no claimed
materialization; a timeout never
manufactures committed metadata for them.

**Contractual exclusions:** this is not a bound on inner commit execution,
execution/admission time, WAL uncertainty, response encoding, channel/socket
backpressure, or end-to-end network response time. In async-index mode the
inner driver awaits its spawned materialization tail on a durability error;
that await is inside the inner commit and is excluded from the visibility budget.
A disconnect or client round-trip timeout is unknown acknowledgement, not proof
of Pending, abort, or absence of writes. A disconnect while a commit is still
waiting to start drops the transaction and releases its pessimistic record
locks; a commit that already started runs to completion.

Pending skips post-ack soft backpressure. A bounded Visible acknowledgement
uses only the remaining budget for that soft brake; Strict retains its existing
five-second soft-pressure ceiling. This is soft pressure, **not a hard memory
admission guarantee**. Dropping only the visibility observer does not cancel
materialization, settle the blocking version, or remove recovery obligations.

Do not retry or roll back Pending writes. Reconcile with `WaitForVisibility`
against the same repository and returned `commit_version`; Bounded zero is an
immediate status check. Visible proves settlement through the position, not
whether an unknown transaction committed (aborted versions also settle). Do not
use a receipt against a deleted/recreated repository. After reconciliation, open
a **new snapshot/transaction** for reads: an old snapshot is not advanced by
waiting. On `reopen_required`, reopen/reconcile first; visibility observation
never repairs projections or upgrades durability. Rust/TS transactional SDK
receipts are adopted in VIS-5a; VIS-5b adds the implicit per-alias SDK
receipts (`extract_receipts` / `reconcile_receipts`, `executeWithReceipts`
plus a `reconcileReceipts` helper — grouped per repository, one observation
at the highest pending position, no resend, and a typed refusal when the
alias's repository cannot be derived unambiguously) and the typed
`changes_since` read (`Client::changes_since` / `client.changesSince`).

### Embedded direct-write receipts (VIS-4a)

`TableManager::{insert, insert_many, delete, set}_with_receipt(..., wait)`
returns a must-use `WriteOutcome<T>` with the ordinary value, an optional
`commit_version`, and `VisibilityState`. Values are respectively `RecordId`,
`Vec<RecordId>`, `bool` (removed), and `bool` (created). `None` means no version
was minted: non-MVCC writes, missing-record delete and empty insert-many do
not expose zero as a reconciliation position or create a visibility timer.

Each caller chooses explicit Strict or Bounded; Bounded zero is an immediate
status sample. W is checked before reopen, and re-sampled on expiry so visibility
wins. Pending preserves the committed value/position and is **not retryable**.
Writer drain and unique-write guards are released before either observation
path, allowing lower posting replay to proceed. Dropping only the observer
restores waiter registration without undoing the write or settling its blocker.

The existing value-only methods (including internal version-returning adapters)
are explicitly Strict, never inheriting a bounded repository default. If reopen
prevents visibility, they return `DbError::WriteCommittedVisibilityPending`
(`write_committed_visibility_pending`) carrying `commit_version`,
`visible_through`, and `reason: "reopen_required"`. This exceptional outcome
means **committed**, not failed/aborted; do not resend it. Reconcile against the
same repository incarnation and then open a new snapshot.

Direct `MvccStore` writes expose analogous receipt forms for set/delete and both
many variants, including immediate-observation no-wait receipt forms. Their
low-level delete still writes a tombstone even for an absent key; missing-record
no-op semantics belong to TableManager. The lower storage/tx layers use local
visibility types; engine receipts use the shared query DTO types.

**No durability upgrade:** direct CRUD remains best-effort/no-WAL; data, counters
and indexes are not a transaction. The row becomes durable first, under a version no
snapshot contains yet. Its footprint for Serializable transactions, its counter and its
index entries follow, and the version is published last. So an `AS OF`
page over a sorted index shows the whole write or nothing of it, and a Serializable
transaction that missed the write cannot commit behind one that has seen it. A read of
the latest state outside a snapshot can see the row earlier when a transaction commits
meanwhile, as it can the rows of another transaction; so can every read of a table
without MVCC, which has no versions.

- A set or a delete holds its row against every other write of it, a direct one or the
  commit of a transaction, from the moment it reads the old value until its version is
  published. Two writes of one row therefore come one after the other, each with the count
  and the index entries that follow from the one before. An insert gets a new id, so it has
  nothing to wait for.
- A write of a row, direct or of a transaction, also waits for a commit of the same row that
  broke off after its journal entry, until the replay has applied it (see [Materialization
  is not durability](#materialization-is-not-durability)). Writes of other rows go on.
- Field names that nobody has stored yet go to disk before the row that uses them, because no
  WAL entry carries them. If that fails, the call returns the error and nothing of the write
  is there. Writers with the same new name share one flush, and it holds no lock of a row or
  a table. A name that a commit or a schema change has given counts as well: the first direct
  write after it stores all such names. When all names are stored, a write pays nothing.
- A `set` or `delete` that has started must be polled to its end or dropped. A future that is
  kept without being polled can hold its row, and every other write of the row waits for it,
  and of the rows that share its lock (1 in 1024). The log names a direct write that waits
  like this after 5 seconds and then every minute.
- While a delete runs, or a set that changes an indexed field, a read through an index
  may already miss the row that a read by its id still returns: the old index entry goes
  before the version is published.
- An index entry that fails does not hold the row back: the call returns the error,
  the row is visible, its index entries may be incomplete until `repair()`, and the
  repository goes on.
- A write whose append fails is not there: the row keeps its value and its version, and the
  call returns the error of the storage.
- When the storage refuses the append and then the removal of what it may have left, the
  outcome is unknown. The call returns `repo_requires_reopen`, and its message says so. The
  row can be there after the reopen, so **read before you repeat an insert**: it would write
  a second row under another id. On disk (Fjall) an append error, for example a full disk,
  always ends like this, because the storage takes no write after it; an in-memory
  repository cannot end like this.
- A caller cancelled before the row is written leaves nothing behind. After that the
  write runs to its end without the caller and becomes visible, so observe before
  writing again. Bound only post-known-outcome observation, never the entire write.
  The embedding application must keep the Tokio runtime running after cancellation
  long enough for detached owned writes to finish and release their row/version state.
- Where the outcome cannot be known (the case above, a write that panics, or a runtime that
  shuts down in the middle of it) the repository refuses further writes until it is
  reopened. Each direct write gets `repo_requires_reopen` then, and nothing of it is written.
- Every later commit in the repository becomes visible only after the write has finished,
  so one slow index entry delays them all.
- After a stop of the process, a kill included, the acknowledged direct writes are there;
  a power loss can take the last of them, because they do not wait for an fsync. The open
  takes the newest version of every table into account, also one that no WAL entry and no
  stored marker names, and one of a table that is not opened. The writes keep their
  versions, and no version that a table still holds is issued again. The number of one that
  is gone can be: of an aborted write, or of a dropped table whose data was removed before
  the next drain pass.
- A write that the stop cut off after its row is there as well, in reads and in `count`. Its
  index entries are missing or belong to the value before, so a read through an index can
  overlook the row or find it under its old value, and with a unique index a duplicate value
  can pass, until `repair()`.
- The open cannot tell these two kinds apart. When there were direct writes since the last
  drain pass, it writes one warning to the log with the names of their tables: run `repair()`
  on them.
- For this the open asks the version log of each table for its last entry. It reads no rows,
  so its cost follows from the number of tables and not from their size. A log that cannot be
  read refuses the open of the repository.
- A build before this one hid such writes after a stop and gave their versions again. The
  first open with this build shows what is still hidden in the data directory, and it can
  stand in place of a value written later. The log names the tables where that is seen.

A receipt promises neither transactional atomicity, fsync/crash durability, `async`
index visibility, nor bounded end-to-end latency. Direct writes add no independent
post-ack brake; existing transactional soft backpressure and execution/admission
limits are unchanged. Implicit/network batch receipts are described above; supported
SDK receipt adoption covers transactional batches since VIS-5a and implicit
per-alias receipts plus the typed `changes_since` read since VIS-5b.

### Materialization is not durability

`materialized` describes the projection outcome, **not a visibility field**.
`false` (`Deferred`) can mean a projection was deferred to idempotent online
orphan replay or cold recovery on repository open. `CREATE INDEX`, `repair()` and the
renaming of a unique or a sorted index wait until the replay has applied such commits; when
one breaks off right before they hold the writers out, they are refused, change nothing and
can be repeated. A later write of a row that such a commit wrote waits, too. None of these
waits has a time limit: after 5 seconds and then every minute the log names who waits for
which version. A `CREATE INDEX` or `RENAME INDEX` request and the commit of a transaction end
their wait with `cancelled` when the request is cancelled, when its client is gone or when the
server stops, and have changed nothing. A refused `RENAME INDEX` leaves no status either, so
the same `request_id` can be sent again. Not covered is the index part of a commit with
asynchronous indexes: such a commit is published before its index entries, so when these fail,
a write of the row does not wait for their repetition, and an entry of a value that is gone
can stay until `repair()`.
`count` answers meanwhile and keeps no number. A visibility acknowledgement
that expires or observes reopen leaves materialization untouched. It is **not
an abort**, nor a
next-open-only or bounded visibility guarantee. Do not replay the transaction
to repair it. A
`wal_durability` error remains a durability warning regardless of this flag;
do not infer guaranteed crash recovery from `materialized` alone. Sources:
`crates/engine/shamir-engine-tx/src/commit/pipeline/phase/materialize.rs`,
`crates/engine/shamir-engine/src/tx/drainer.rs`,
`crates/engine/shamir-engine/src/tx/recovery.rs`,
`crates/engine/shamir-engine/src/tx/commit.rs`.

For commits that allocate a version, Strict acknowledgement waits for the
contiguous completion watermark W to reach it (all versions through it must
materialize or abort). Read-only/empty commits skip this wait. A stuck lower
version can delay Strict acknowledgements indefinitely. Bounded expiry or
reopen returns Pending, not Deferred or proof of visibility. Embedded direct
writes now expose receipts or explicit Strict exceptional outcomes as described
above. Sources: `crates/engine/shamir-engine/src/tx/ack/`,
`crates/engine/shamir-engine/src/table/write_receipt/`,
`crates/storage/shamir-tx/src/mvcc_store/write_receipt/`.

`requires_reopen` is repository state, **not a generic wire error code or a
TransactionInfo field**. The commit-entry metadata reason is
`wal_requires_reopen` (documented above); a pending AsOf read instead maps to
`as_of_reopen_required` (below). Sources:
`crates/engine/shamir-engine/src/tx/commit.rs`,
`crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`,
`crates/storage/shamir-storage/src/core/error.rs`.

## BatchError → DbResponse.Error.code

This table exhausts the fixed mapping in
`crates/server/shamir-server/src/engine/db_handler/handler::error_code`. Structured
`QueryError.code` values are forwarded verbatim, so this is not a closed
allowlist of every operation-specific DDL/query code.

The wire carries a numeric `WireFaultCode`, not these strings. Most labels
have their own code; the following arrive folded: `limits`,
`pagination_too_large`, `work_budget_exceeded`,
`too_many_iterations` and `invalid_page_size` as `validation`;
`tx_cross_repo_not_supported` and `cursor_with_version_not_supported` as
`unsupported_operation`; `query` as `invalid_request`; `tx_forbidden` as
`access_denied`; `tx_error`, `cursor_error` and `interner_id_not_issued` as
`internal`. A label a function or a validator invents arrives as
`invalid_request`.

Labels with a code of their own beside the ones named elsewhere on this page:

| Code (number) | Refusal |
|---|---|
| `rename_index_failed` (98) | `RenameIndex` could not be completed |
| `cross_family_collision` (99) | the index name exists in several index families; drop it first |
| `repository_replaced` (100) | the repository was replaced while the batch was running; earlier operations may have run |
| `gateway_op_disallowed` (101) | a function ran an operation its database gateway does not allow |
| `invalid_username` (102) | the username is not acceptable |
| `tx_already_open` (103) | the session already has an open transaction |
| `tx_wrong_db` (104) | the handle belongs to another database |
| `tx_wrong_repo` (105) | the handle belongs to another repository; the transaction was discarded |
| `unknown_repo_scope` (106) | field ids were sent for a repository without its scope; `op_trace` (member 4) holds the slot of the operation that sends them |
| `buffer_config_no_effect` (107) | the buffer configuration would have no effect |
| `cursor_id_conflict` (108) | the cursor id is already in use; retry |
| `unsupported_query_version` (109) | the server does not support the request's query language version |
| `transaction_aborted` (110) | a sub-batch or loop body aborted |
| `tx_rollback_only` (111) | an earlier batch of the transaction was refused after it staged writes; roll back and start again |

| Code | Source variant / meaning |
|---|---|
| `pagination_too_large` | `LimitExceeded(PageSize / Offset)` |
| `work_budget_exceeded` | `LimitExceeded(Work / TotalQueries)` |
| `result_too_large` | `LimitExceeded(ResultBytes)`; policy-enabled execution materialization budget |
| `nesting_too_deep` | A nesting bound, see [Nesting refusals](#nesting-refusals) |
| `too_many_iterations` | `LimitExceeded(Iterations)` or legacy `TooManyIterations` |
| `limits` | `TooManyQueries` or `TooDeep` (dependency depth) |
| `validation` | `CircularDependency`, `UnknownAlias`, `AfterPathIgnored`, `InvalidWhenFilter`, `InvalidCondCondition` |
| `timeout` | `ExecutionTimedOut` (the cooperative execution deadline) or `Timeout`. A non-transactional batch can have applied earlier writes |
| `lock_timeout` | `LockTimeout` |
| `server_busy` | Server refused this operation. Examples (not exhaustive): bounded admission above `2 × argon2_concurrent_max`, permit-wait deadline expiry, or clock read/calculation failure; clock failure can also cause a refusal during permit acquisition. The Argon2 refusal counter counts these refusals. Post-auth per-session in-flight-slot refusal also uses `server_busy` but does not increment the Argon2 counter. A function call or a WASM validator that finds no free place or memory also uses `server_busy`: a refused validator write was not made, while a function refused on a nested call may already have written through earlier, non-transactional operations. The refused operation itself made no change; this does not establish that other operations in a mixed batch did not execute or mutate state. Retry only a known-refused, plain top-level `CreateScramUser` with backoff; a generic `query` error does not prove a busy refusal. |
| `unknown_db` | Untagged `QueryError` with empty alias and message containing `not found` (legacy heuristic, can include repository lookup failures) |
| `access_denied` | Untagged `QueryError` beginning `access denied:`; also forwarded when explicitly coded, including `the authorized table registration changed during the request` (the table name of a batch or table/index DDL holds another table than the one authorized; retry authorizes again) |
| `query` | Other untagged `QueryError` |
| `tx_cross_repo_not_supported` | `CrossRepoNotSupported` |
| `cursor_not_found` | `CursorNotFound` |
| `cursor_expired` | `CursorExpired` |
| `cursor_limit_exceeded` | `CursorLimitExceeded` |
| `cursor_temporal_not_supported` | `CursorTemporalNotSupported` |
| `cursor_with_version_not_supported` | `CursorWithVersionNotSupported` |
| `invalid_page_size` | `InvalidPageSize` |
| `cursor_page_too_large` | `CursorPageTooLarge` (serialized cursor page cap) |

### Nesting refusals

`nesting_too_deep` is its own wire code (85). It means "simplify the request",
never "the client is broken": it is not retryable in any client, and the fault
carries the bound that was exceeded in `numeric_limit` (member 9), never any
part of the request. A transaction aborted by it carries the same code and
bound in its `reason` fault. Depth is refused before the recursion it guards.

| Bound | What is nested |
|---|---|
| 256 | MessagePack containers of the whole request body, and of one INSERT record |
| 10 | Batch operations inside each other, at decode time |
| `limits.max_nesting_depth` (default 4) | Sub-batches and `ForEach` bodies, at planning time |
| 64 | Filters, filter values and select expressions; write operands and records; schema-default literals of a schema migration |

The dependency-chain bound stays `limits` and the foreign-key cascade bound
stays `fk_violation`: neither is the nesting of a body.

## Write refusals: field faults

A write refused by a declarative schema arrives with the code of the violated
rule, not a generic `validation`:

| Code (number) | Refusal |
|---|---|
| `missing_required` (86) | required field absent |
| `type_mismatch` (87) | wrong type, list element type included |
| `out_of_range` (88) | `min`, `max` or `unsigned` violated |
| `not_in_enum` (89) | value outside `one_of` |
| `wrong_length` (90) | `len` violated (string or collection) |
| `too_short` (91), `too_long` (92) | `min_len`, `max_len` violated |
| `null_not_allowed` (93) | null on a field that is not nullable |
| `bad_format` (94) | `format` violated |
| `compare_violation` (95) | comparison with another field of the record |
| `fk_violation` (8), `unique_violation` (7) | `foreign_key`, `unique` rules |
| `validation` (6) | a custom scalar predicate, or a validator's own refusal |

The DDL refusals that an index resolves are `fk_requires_index` (96) and
`unique_requires_index` (97). Dropping a referenced table is
`still_referenced` (44). None of 86..97 is retryable.

One refusal travels as the fault itself: `{0: code, 2: repo, 3: path}`, where
`repo` is the scope slot of the request and `path` holds field ids of that
repository's dictionary. Several refusals of one write travel as nested faults
(member 10, at most 32, each with its own path); the outer code is their common
code, else `validation`. The same fault is the `reason` of an aborted
`TransactionInfo`. A WASM validator can name only the codes of this table; any
other spelling arrives as `validation`.

## Rights of the dictionary operations

`InternerDump` and `InternerTouch` need no superuser: the engine requires `Read`
and `Write` on the repository, and refuses with `access_denied`.

### Post-execution response rejection

`result_too_large` also comes directly from encoded Execute response enforcement,
after execution and subscription activation. It can therefore follow committed
writes and discard the transaction metadata: **it is not proof of rollback and
not a blind-retry guarantee**. Reconcile the outcome before issuing writes
again. Serialized cursor page rejection is `cursor_page_too_large`, not
`result_too_large`.

The bound is the lowest of the request's `max_result_size`, the server's
`max_result_size_bytes` and, on a stream connection, one frame (16 MiB). What a
reply over it leaves behind:

| Request | Effect |
|---|---|
| Reads, lists, `changes_since` | none; ask for less |
| Transactional `Execute` | none when the results alone are over the bound: refused before the commit. It is committed when only the receipt and the envelope pass the bound, or with `enforce_result_size: false`. Administrative operations stay in effect either way |
| Plain `Execute` | all operations, or only those before the refusal |
| `TxExecute` | the transaction is rolled back and its handle is gone; administrative operations stay in effect |
| `CreateCursor`, `FetchNext` | none; no cursor is opened, an open one stays in place |

The first four rows share the code `result_too_large`, so the clients call the
outcome of an `Execute` with a write unknown. Sources:
`crates/server/shamir-server/src/engine/db_handler/handler`,
`crates/server/shamir-server/src/engine/db_handler/cursor_handlers`.

### AsOf read errors (forwarded QueryError.code)

| Code | Meaning / action |
|---|---|
| `as_of_future_version` | Requested version exceeds the repository allocation high-water mark; use an existing version or a consistent snapshot position. |
| `as_of_below_history_floor` | The history the point needs has been removed (retention or purge); read a later version or time. |
| `as_of_reopen_required` | Requested allocated version cannot settle because the repository requires reopen; reopen/reconcile before retrying. |

Allocated AsOf positions above the contiguous completion watermark wait until
all versions through the requested position materialize or abort, bounded by
`transactions.read_visibility_timeout_ms` and the remaining execution/call
budget; expiry returns `as_of_visibility_timeout` without settling a version
or changing the requested position. Positions at or below the watermark do not
wait, even when reopening is required. Sources:
`crates/engine/shamir-engine-table/src/read/planning/read_temporal.rs`,
`crates/storage/shamir-tx/src/gate/repo_tx_gate.rs`,
`crates/storage/shamir-storage/src/core/error.rs`,
`crates/server/shamir-server/src/engine/db_handler/handler`.

### Interactive handle lifecycle

`TxExecute` removes the handle on **`ExecutionTimedOut`** (`timeout`) and
**every `LimitExceeded` kind** listed above. It also removes it on `tx_expired`
(absolute lifetime exhausted) and `tx_too_large` (staged bytes above the server
transaction cap). Removal initiates rollback/RAII cleanup, not a commit.
Do not continue using the handle; start a new transaction after correcting the
cause (source: `crates/server/shamir-server/src/engine/db_handler/repo_admin/tx_handlers.rs`).

Classification uses the **variant**, not merely the wire string. Legacy
`TooManyQueries`/`TooDeep` also map to `limits`, but are not in the handle-removal
match; legacy `TooManyIterations`/`NestingTooDeep` similarly share codes with
`LimitExceeded` without its cleanup rule. `Timeout` (also `timeout`), `LockTimeout`,
and ordinary `QueryError` do not trigger that match. In particular a
`string_agg` accumulator-cap error is a query error, not `LimitExceeded`.

Other direct interactive codes: `tx_already_open` (one open tx per session),
`tx_error` (registration failed), `tx_not_found`, `tx_forbidden` (wrong session),
`tx_wrong_db`, and `tx_wrong_repo`. Version/admin gates can return
`unsupported_query_version` or `permission_denied`; destructive-op HMAC gate
codes are forwarded. These gates do not apply the budget-error removal rule.
`TxCommit` removes a valid, correctly addressed handle **before** attempting
commit, regardless of Visible, Pending, aborted or error outcome, including an
invalid commit policy. Pending releases snapshot ownership normally and never
re-registers the handle. Version/ownership/address gates still precede removal.
Rollback also removes it (source: `crates/server/shamir-server/src/engine/db_handler/repo_admin/tx_handlers.rs`).

### A refused batch in an interactive transaction

A refused `TxExecute` batch can have staged writes first: an earlier operation,
an earlier loop iteration, or a referential action (`ON UPDATE` changes the
children before the parent update is checked). A commit never stores a part of
such a batch:

- If the batch staged anything (a record write or removal, an index posting, a
  unique reservation, a vector), the transaction can only be rolled back. Every
  later `TxExecute` and `TxCommit` answers `tx_rollback_only` before anything
  runs; the handle stays open until `TxRollback` (or its lifetime ends). The
  refused batch itself answers with its own code.
- If it staged nothing, the transaction stays usable. Reads, version
  checks (`expected_version`), foreign-key barriers and record locks of the
  refused batch are kept: they can only make the commit stricter, so it can
  still end in a conflict on a row the transaction did not write.
- The state is held by the server (or the embedded `TxContext`), so it holds
  when the reply is lost and on a resumed session.

`tx_rollback_only` is not retryable; the client action is
`rollback_and_restart`. Administrative writes of a batch commit at once and are
not undone by the rollback. A transactional `Execute` drops everything of a
refused batch, as before. Embedded `ShamirDb::tx_commit` returns the same error
and drops the context.

## Commit outcome reasons and retry decisions

Commit errors are mapped to transaction metadata, not necessarily to a top-level
`DbResponse.Error`. Single-batch execution and interactive commit use the same
`TxError::into_transaction_info` mapping
(`crates/engine/shamir-engine/src/tx/commit.rs`,
`crates/engine/shamir-db/src/shamir_db/execute/core/db_tx.rs`).

| Metadata value | Meaning / action |
|---|---|
| `abort_code: "tx_conflict"` | SSI, phantom, or wound-wait conflict. Retryable as a **new transaction**, re-reading state. TypeScript SDK labels this code retryable; it does not automatically retry. |
| `abort_code: "version_conflict"` | Commit-time CAS mismatch; also used by staging-time CAS errors. Re-read and refresh the expected version before retrying; do not blindly resend the stale expectation. |
| `abort_code: "unique_violation"` | Unique constraint failure. Not retryable without changing input/state. |
| `abort_code: "skip_aborted"` | A `QueryEntry` with `abort_on_skip: true` was skipped in a single-call transactional batch; the whole batch was aborted. Not retryable without changing the input. |
| `abort_code: "table_rename_in_progress"` | A table is frozen for rename, or a table the transaction wrote was dropped, re-created or renamed after the writes were staged; nothing was applied. If a rename is underway, wait for it to finish, then resolve the active table and submit a new transaction. |
| `schema_migration_in_progress` / `schema_migration_in_doubt` (60 / 61) | An application-schema migration holds the database: writes, DDL and stored-procedure calls are refused before any effect. `_in_progress` is retryable after the runner finishes; `_in_doubt` needs migration recovery first. Every schema-migration refusal has its own code (60–69, [operations guide](../guide/07-operations.md)). |
| `status: "indeterminate"` + `error: "wal_outcome_unknown"` | WAL outcome unknown AFTER the frame was queued; carries the ATTEMPTED `commit_version` (no success claim). Reopen and reconcile by reading first; never blind-retry and never treat as rolled back. Implicit single ops fail with the stable `wal_requires_reopen` code carrying the attempted commit_version as a typed field of the batch error. An admission refusal BEFORE admission is `status: "aborted"` with `reason: "wal_requires_reopen"`. |
| `abort_code: "wal_retention_exceeded"` | Retained sealed WAL exceeded `durability.wal_retention_max_bytes` under `on_wal_retention_exceeded: refuse_writes`. Retryable: transient admission refusal; clears once the drainer truncates, then a retried commit succeeds. |
| `reason` beginning `storage: ` | Storage diagnostic, not a stable retry code. Investigate the underlying failure. |
| `reason` beginning `tx expired: elapsed ` | Engine commit lifetime check failed; diagnostic includes elapsed/max durations, **not** the literal code `tx_expired`. Begin a new transaction. |
| `error: "wal_durability"` with committed status | Published writes; **not retryable**, no rollback. |

A direct write can also return `table_rename_in_progress` while a table is frozen for rename.

## What a refusal leaves: one rule for all clients

A refused request can have written something. Every client answers it the same way
(`is_outcome_unknown()` in Rust, `isOutcomeUnknown(error)` in TypeScript and Node), and so does the
`outcome` of the [named form](../../../crates/query/shamir-query-named/NAMED_FORM.md), section 14. The rule
and the place in the server that proves each code are in
`crates/query/shamir-query-types/src/ops/batch/vis/refusal/`; a test compares the copy of the TypeScript
client. "Nothing was written" needs a proof, "nobody knows" does not:

| What was sent | Nothing was written only if the code is |
|---|---|
| A batch that commits operation by operation (not `transactional`, more than one operation, a loop or a `call`) | one from before the first operation: the version, the declared dictionaries, the database, the rights of an administrator, a node that only reads, a migration that runs or is in doubt |
| One operation on records, or a `transactional` batch of them | any but `wal_outcome_unknown`, `wal_requires_reopen`, `wal_durability`, `internal`, `schema_migration_postcondition_failed`, `cancelled` and `result_too_large` |
| The same with a `subscribe` beside the write | also not `unknown_table` and `server_busy`: subscriptions start after the commit, so the write is stored |
| One administrative operation or request | one from before its first step: a missing right, a name that is taken or not there, a wrong schema version. `rename_index` can leave both indexes, `create_scram_user` a user without its roles |
| An administrative operation in a transaction | as outside of one: it commits on its own, and no rollback undoes it. Such a batch that was aborted is unknown, too |
| `tx_commit` | `tx_rollback_only`, `read_only_replica`, `visibility_wait_invalid`, `unsupported_query_version`. Not `tx_not_found`: an earlier commit whose reply was lost has ended the transaction |

1. `wal_requires_reopen` as an error of a write is the answer to a commit whose end the server does not know;
   the refusal before admission has the same code. As `abort_code` of an aborted transaction it is a proof.
2. `timeout`: the deadline is asked for the last time before the commit. Nothing of one operation on records or
   of a transaction is left. A batch that commits operation by operation keeps what it did before.
3. `dictionary_mismatch` proves nothing for a batch with a `call`: a request of the function can be refused with it
   after the function wrote. The clients fetch the dictionary and send a batch again only when it is a proof.
4. A request that only reads, opens or repeats something leaves no write, whatever refuses it.
5. What a client refuses itself was not sent, and the answer is no: in Rust it is `ClientError::NotSent`.

## Read-only visibility reconciliation (protocol v5)

`WaitForVisibility { query_version: 5, db, repo, version, visibility_wait }`
returns `VisibilityObserved { version, visibility }`. Repository READ access is
required. `visibility_wait` is `{ mode: "strict" }` or
`{ mode: "bounded", timeout_ms: N }`. Zero is an immediate status check,
not infinity. Excessive bounded waits and forbidden strict waits are rejected
with `visibility_wait_invalid`, never clamped. Unallocated positions are rejected
with `visibility_future_version`. Legacy query versions are rejected before lookup.

`Visible` proves settlement through a **position**, not whether an unknown
transaction committed: aborted allocated positions also lie beneath the settled
prefix. It does not upgrade WAL durability, materialization, index readiness, or
push delivery. Open a new snapshot after reconciliation; old snapshots do not advance.
Pending carries the sampled `visible_through`, `blocking_version = visible_through + 1`,
and `reason: timeout | reopen_required`. Settlement wins over timeout and reopen.
The operation mutates no transaction, creates no snapshot or background polling task,
and cancellation drops only its temporary observer.

Positions are repository/incarnation-scoped. **Current limitation:** this request
has no receipt identity field, although repository identity exists internally.
The server cannot detect a stale receipt for a deleted/recreated repository at the
same name. Do not reconcile such receipts against a replacement repository.

Allocated-but-unsettled AsOf reads use `transactions.read_visibility_timeout_ms`,
limited by the remaining execution/call budget (including interactive execution).
Expiry returns the structured `as_of_visibility_timeout` response with `requested`,
`visible_through`, and `blocking_version`; no older snapshot/data is substituted.
Future-version and reopen errors remain distinct. A read-specific timeout leaves
an interactive handle open; an enclosing execution deadline still removes it.
This bounds the visibility wait, not inner execution, storage I/O, or network delivery.
Embedded table reads can select explicit strict waits with
`FilterContext::with_read_visibility_wait(VisibilityWait::Strict)` or bounded
budgets; strict is not represented by zero. Execution/call budgets are sampled
at the observation seam after asynchronous prerequisites.
Commit acknowledgements default to Strict and support explicit Strict or Bounded waits as above; Bounded returns committed receipts.

`tx_begin` returns effective idle and absolute transaction timing as optional exact fields. Timers start on actual open, not while a request waits to start. In-flight work suspends idle expiration until it completes, but absolute lifetime continues. Older servers may omit these fields.

## `changes_since` and the sampled settled prefix

The admin read `changes_since { repo, cursor, limit }` returns `events`,
`gap_at`, and — since VIS-4c — `visible_through`: the settled prefix W sampled
once, before the journal read (source:
`crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_retention.rs`). The field is
additive and omitted when the repository's visibility gate is not initialized;
old payloads and old clients are unaffected.

Semantics:

- The `visible_through` value is sampled before the journal read and is not a coverage certificate. After a buffered commit, the sample can include the committed version while the recoverability clamp omits that event from the returned page. Never infer event delivery from the sample or advance the event cursor to it.
- An EMPTY event list is **not** proof that a pending write aborted or
  vanished: if `visible_through` is below your write's commit version, the
  write is committed-but-pending — reconcile with `WaitForVisibility` and do
  not resend.
- Each change's `value` is the stored record, keyed by field ids. Name it with
  the dictionary the request declared: Rust `Client::changes_since_with_dictionary`
  returns it, and `Client::name_record` names by that dictionary only.
- A change names its table by name. A table dropped and created again under
  that name is another table: request `incarnations: true` (Rust
  `Client::changes_since_with_incarnations`, TS
  `client.changesSince(db, repo, cursor, limit, true)`, shell
  `changes REPO FROM --incarnations`) and each change also carries `incarnation`,
  the 16 bytes of the table it was written to. It is absent for journal entries
  written by an earlier build, and a server that does not know the request member
  refuses the request.
- Every `changes_since` page may carry `lineage_id` and `history_epoch`; compare the pair before using events or advancing a cursor. A mismatch means reread/resynchronize tables; missing fields from an older server mean identity unknown.
- Successful `SubscribeGrant` replies can carry the same optional pair as members 4 and 5. Compare it with local identity before trusting pushes; reread tables on mismatch. Refused grants carry neither field.
- After dropping a replication subscription, the replica may become writable without changing local identity. Readers of the old leader see a mismatch and start over; readers of the replica continue on the same identity.
- Unknown numeric faults are readable as `unknown_fault(N)` and never retryable. Reads are `not_applied`; write outcomes follow request effects; an aborted transaction stays `not_applied` even if its abort code is unknown.


For operators: the acknowledgement side of the same mechanism is exported as
the `shamir_visibility_*` metrics with structured, rate-limited expiry logs
(see the operations guide). A visible acknowledgement — like materialization —
implies nothing about push delivery: subscription events remain bounded by the
settled prefix and are delivered as hints, never as a commit receipt.
