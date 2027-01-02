# Known Limitations

ShamirDB is an alpha-stage database (see the [Project Status](../../README.md#project-status)
section in the root README). This document is a single, honest,
citation-backed list of the architectural limitations known to exist in the
current codebase. Every bullet cites the source file/line (or the
already-published reference doc) that backs the claim, so the list stays
verifiable rather than aspirational.

This is not an exhaustive bug list — it covers **structural** limitations:
things the current design does not attempt to solve yet, as opposed to bugs
that will be fixed without a design change. Where a limitation has a tracked
follow-up, that is noted as "planned, see roadmap" rather than an internal
task id (task IDs are internal to the development process, not a public
artifact).

## P34-03b — physical table-store naming compatibility

Table catalogue records may contain an optional node-local `store_id`, and tables created or renamed by a new binary use incarnation-qualified physical store names. New binaries open old id-less catalogue rows and old store names unchanged; old binaries are not guaranteed to open ID-bearing tables. Rolling back after new CREATE/RENAME requires restoring a pre-change backup. No migration or orphan-store purge is performed by this change.

`RENAME TABLE` leaves the old stores on disk, and a later `DROP TABLE` removes only the current ones. Stores and repository directories nothing owns (left by a rename or by earlier versions) are reported in the log at start and never removed automatically; `DROP REPO` removes the whole directory with them.

## P34-03e — rename-in-doubt fence has no clean rollback exit

Once a rename attempt ends in doubt, the rename fence stays raised and there is no "known rolled back" exit from it short of a process restart: a fenced retry that the catalogue answers `NotCommitted` transfers back into doubt (the fence is re-raised), so the pair can never be proven rolled back from inside the running process. Additionally, every fenced retry copies the source table's three stores again, and each failed attempt leaves those copies behind; orphaned store copies accumulate until cleanup runs. Sources: `crates/engine/shamir-engine/src/repo/instance/repo_instance/catalog/rename_attempt.rs`, `crates/engine/shamir-engine/src/repo/instance/repo_instance/catalog/rename_fence.rs`, `crates/engine/shamir-engine/src/repo/instance/repo_instance/catalog/rename_freeze.rs`.

## Границы первого релиза

- **High availability is not provided: there is one write leader, no leader election, quorum, or automatic failover.** This is recovery, not promotion. After a leader crash: stop replication and writes; take offline backups of leader and followers; do not treat `Resume` or a raised bookmark as repair; for full replay export verified authoritative logical data into a new independent lineage with the same schema and load it via ordinary writes; create empty followers with the same schema and no secondary indexes; recreate profiles/subscriptions, rebind them to the new upstream, and start replay; verify the new head before returning writes. The seed path is distinct from this replay repair: install the seed artifact into a NEW follower data directory (the installer refuses an existing ordinary destination), then `Resume` the fresh subscription the installer created on that directory — see `guide/09-seed-recovery.md:28–42`. An alternative matching follower image (data plus its upstream bookmark) requires separate verified tooling. Missing pieces: fencing/isolation of the old leader, promotion, readiness validation of the promoted leader's data, and client/service redirection ([runbook](guide/07-operations.md#after-a-leader-crash); [seed recovery](guide/09-seed-recovery.md)).
- **HTTPS REST is bound to an open connection.** A REST session works only while the connection that opened it is open, serves only `ping` and stateless requests, and the listener has no CORS, so a browser reaches it only from its own origin ([TRANSPORT_HTTP.md](client-server-protocol-spec/TRANSPORT_HTTP.md)).
- **No at-rest encryption.** Operators must encrypt data, WAL, backup, and export volumes, restrict access to data and parent directories, and protect seed artifacts ([data protection](security/data-protection.md)).
- **Rollback restores a verified pre-upgrade backup.**
- **Embedded `ShamirDb::init` has no server data-directory gate.** The embedded API neither acquires the server maintenance lock nor checks the format epoch; callers opening a server data directory must perform both checks and keep the lock alive for the store lifetime (`crates/engine/shamir-db/src/shamir_db/shamir_db/core.rs`).
- **Upgrade requires stopping the service** for backup and format migration ([operations guide](guide/07-operations.md#штамп-формата-и-обновление-версии-format-epoch)).
- **Data compatibility begins with the first released format epoch.** This is not a promise to open arbitrary pre-release catalogs; data from before the first release requires logical export/import ([compatibility policy](COMPATIBILITY_POLICY.md); [operations guide](guide/07-operations.md)).
- **Procedures are not wholly transactional:** individual `db_*` calls and ordinary batches do not undo completed operations. Only a transactional `db_execute` batch is atomic; it does not make DDL, database rename, or replication Pull apply atomic under the schema-migration fence. The fence's residual windows and manual operator actions are listed in [the fence design, §4.6](../dev-artifacts/design/app-schema-migrations.md#46-residual-limits-of-the-maintenance-fence-documented-not-redesigned).
- **No long-running memory test and no full-volume test.** Resident memory has been measured in one-shot runs only (up to 4.7 GiB after loading 1,000,000 rows with all six index families), not over a long soak, so unbounded growth over days is not ruled out. Failure of the disk is covered by injected errors (WAL, checkpoint, online backup) and one real I/O failure, but no test fills a real volume: the behaviour of the server on `ENOSPC` is not verified. Keep free disk space and monitor memory.

- **QUIC.** A `kind: quic` listener serves the Rust client, the Node package and the shell (`tls_exporter`) or browsers over WebTransport (`tls_no_export`). One stream per connection, no address migration, no 0-RTT, and no fallback when UDP is blocked. The live test of the browser client over QUIC runs in Chrome/Edge only ([TRANSPORT_QUIC.md](client-server-protocol-spec/TRANSPORT_QUIC.md)). Followers replicate over TCP+TLS only.

See [detailed first-release boundaries](guide/first-release-boundaries.md).

## HTTP egress (`ctx.http_fetch`)

`ctx.http_fetch` has a built-in HTTP/1.1 client: one connection per request, 30 seconds for the whole request and never longer than shortly before the time limit of the calling function (30 seconds by default, shared with nested calls), 16 MiB of response body, 1 MiB and 1024 fields of response headers. Trailers after a chunked body are dropped. Redirects are returned to the function, not followed; compressed bodies are not decoded; proxy environment variables are not read. HTTPS trusts the certificates of the operating system (`SSL_CERT_FILE` and `SSL_CERT_DIR` replace them); they are read once, so adding or removing a certificate authority needs a server restart. Certificate revocation is not checked, nor is the "Untrusted Certificates" list of Windows. On Windows only root certificates that are already installed count: Windows itself downloads many public roots on first use, this client does not. If a public site fails with `UnknownIssuer`, install its root certificate or set `SSL_CERT_FILE`, then restart the server. A certificate that cannot be read or used is skipped. A host without any trusted certificates cannot use `https`. Error texts are for people and may change; do not match on them.

## 1. Transactions

- **One `update` or `delete` cannot change more rows than a transaction holds.**
  The rows are collected in memory before anything is staged; past
  `max_tx_bytes` (else 64 MiB) of row bytes the statement is refused with
  `tx_too_large`, a `delete` included. There is no streaming mass write: split
  the work by a narrower condition. The limit is checked per statement against
  the rows already staged; inserts and upserts are not stopped by it before the
  commit or the end of the interactive step. The deadline and cancellation are
  checked between scan batches of 1000 rows, not during the foreign-key scans
  or while the changes are staged. Sources:
  `crates/engine/shamir-engine-table/src/write/update/select_rows.rs`,
  `crates/engine/shamir-engine-table/src/write/update/row_budget.rs`.
- **Write acknowledgements wait for contiguous settlement, not just their own
  projection.** For a transaction that allocates a version and ordinary
  non-transactional writes, the visibility wait requires W to reach that version:
  every version through it must materialize or abort. Read-only/empty commits
  that allocate nothing skip this wait. One stuck lower version can indefinitely
  delay every higher acknowledgement in the same repository; the five-second
  warning and 50 ms recheck are not give-up timeouts. Sources:
  `crates/engine/shamir-engine/src/tx/commit.rs`,
  `crates/storage/shamir-tx/src/gate/repo_tx_gate.rs`,
  `crates/storage/shamir-tx/src/mvcc_store/mod.rs`.
- **Post-WAL projection failures wait for online orphan replay.** Failed
  visibility projections leave the version unsettled and wake the drainer;
  acknowledgement waits for replay and contiguous W progress, rather than
  treating WAL publication as visibility. Persistent replay failures can keep
  the wait pending. On `ReopenRequired`, transactional outcomes become
  `Deferred` (`materialized: false`), but the non-transactional acknowledgement
  helper only logs and returns normally without establishing visibility. Neither
  is permission to blindly retry committed writes. Sources:
  `crates/engine/shamir-engine-tx/src/commit/pipeline/phase/materialize.rs`,
  `crates/engine/shamir-engine/src/tx/drainer.rs`,
  `crates/engine/shamir-engine/src/tx/commit.rs`,
  `crates/storage/shamir-tx/src/gate/repo_tx_gate.rs`.
- **`AsOf(v)` can wait indefinitely for an allocated, unsettled version.**
  Callers must cancel the read if they need a bounded wait; cancellation does
  not settle a version or substitute Latest. An unallocated future version is
  rejected (`as_of_future_version`); a pending position requiring reopen yields
  `as_of_reopen_required`. Positions already at/below W do not wait. Sources:
  `crates/engine/shamir-engine-table/src/read/planning/read_temporal.rs`,
  `crates/storage/shamir-tx/src/gate/repo_tx_gate.rs`,
  `crates/storage/shamir-storage/src/core/error.rs`.
- **Embedded API: a read without a declared dictionary inside a transaction finds
  its repository by name once more.** If the repository is replaced under the same
  name between the check of `tx_execute*` and that lookup, the read sees the new one.
- **A query outside a transaction may see a part of a commit.** It reads the newest
  published values, and the rows of one commit are published one after another.
  While a large commit is being published and a smaller one overtakes it, a query
  can return some of its rows with new values and others with old ones. A commit
  is never seen in part once its writer has been answered. Queries that must
  agree with each other or with one moment belong into a `snapshot` transaction.
  Sources: `crates/storage/shamir-tx/src/mvcc_store/write_receipt/cell_publish.rs`,
  `crates/storage/shamir-tx/src/gate/repo_tx_gate/core.rs`.
- **`count(*)` over an indexed equality reads the rows it counts, not the whole
  table.** With one `eq` or `in` condition on a regular or unique index and
  nothing else, only the postings of the index lookup are read and checked
  against the condition, so a row deleted or changed at that moment is not
  counted. Other aggregate answers taken while rows change can still differ
  from a later `select`. Source:
  `crates/engine/shamir-engine-table/src/read/execution/dispatch.rs`.
- **Search in a `pessimistic` transaction scans the table.** Vector, full-text
  and functional conditions there do not use their index, and a vector search
  holds shared locks on every row its other conditions admit (all rows when
  there are none) until the transaction ends.
- **Snapshot/Serializable table reads trade shortcuts for correctness.**
  Latest-state counter, secondary-index, MIN/MAX and sorted-order shortcuts
  are bypassed inside these transactions: reads scan the pinned MVCC snapshot
  plus the staged overlay, so large tables pay O(N), with sorting when needed.
  A pessimistic read of a table it wrote scans that table with its staged
  writes too; of a table it did not write it keeps latest-committed state
  with locks, and non-transactional reads keep their applicable shortcuts.
  This describes ordinary latest-mode table reads, not explicit temporal
  reads or EXPLAIN. Sources:
  `crates/engine/shamir-engine-table/src/read/dispatch`,
  `crates/engine/shamir-engine-table/src/table_manager/accessors/table_manager_streaming.rs`.
- **Snapshot/Serializable vector similarity trades ANN for exact ranking.**
  Bare vector similarity and a single vector conjunct with residual predicates
  rank over the pinned snapshot plus staged overlay, not the latest ANN graph:
  O(N*d) distance work plus sorting. `_id` ordering and keyset pagination also
  use the snapshot-aware scan. Sources:
  `crates/engine/shamir-engine-table/src/read/vector/filtered_vector.rs`,
  `crates/engine/shamir-engine-table/src/read/dispatch`,
  `crates/engine/shamir-engine-table/src/table_manager/accessors/table_manager_streaming.rs`.
- **Index-only transactions are outside the writer-drain protocol.** Commit
  enters table drain guards by iterating `tx.write_set.keys()`, not
  `index_write_set`; an index-only transaction therefore does not participate
  in that drain/fence mechanism. Do not generalize data-writer drain guarantees
  to index-only commits (`crates/engine/shamir-engine-tx/src/preparation/pre_commit`).
- **Execution time budgets are cooperative, not preemptive.** A stalled
  operation is not interrupted at its deadline. Checks stop subsequent dispatch
  and run before a transactional batch's commit decision; once commit starts it
  is not cancelled by the execution timeout
  (`crates/engine/shamir-engine/src/query/batch/exec/exec_scope.rs`,
  `crates/engine/shamir-engine/src/query/batch/exec/batch_execute`). Runtime work
  is enforced across nested/dynamic dispatch, but counts aliases, not rows or
  instructions (`exec_scope.rs:85-115`, `batch_execute.rs:560,687`).
- **Runtime materialization byte enforcement is ON by default in the server**
  (`security.query_limits.enforce_result_size`, default `true`) and OFF in
  embedded/WASM facade execution. It bounds the bytes MATERIALIZED by one
  execution (a conservative estimate, not the serialized response length or
  RSS); the server also refuses an encoded response larger than the
  request/server-clamped `max_result_size`. Cursor pages have a separate
  serialized cap. Intermediates and nested/ForEach containers consume one root
  budget, with no give-back when results are dropped
  (`crates/server/shamir-server/src/engine/db_handler/config.rs`,
  `crates/query/shamir-query-types/src/ops/batch/plan/exec_policy.rs`,
  `crates/engine/shamir-engine/src/query/batch/runner/result_size.rs`).
- **A post-execution `result_too_large` is not proof of rollback.** Encoded
  response enforcement runs after execution and subscription activation, so
  rejection can follow a committed write and omit its transaction metadata.
  Reconcile the outcome; do not blindly retry. Serialized cursor pages instead
  use `cursor_page_too_large`, not `result_too_large`. A transactional batch
  whose results alone do not fit into one frame of the connection is refused
  before its commit; a plain batch is not. Sources:
  `crates/server/shamir-server/src/engine/db_handler/handler`,
  `crates/server/shamir-server/src/engine/db_handler/cursor_handlers`.
- **Nested string_agg inherits the root accumulator cap.** A smaller nested
  batch `max_result_size` does not lower this cap. Each group's accumulator is
  capped separately (root result-size cap, at most 100 MiB); separator is capped
  at 1024 bytes. Accumulator overflow is a query error with a
  `result_too_large: ResultBytes …` diagnostic, **not** `LimitExceeded`, so it
  does not invoke the TxExecute budget-error handle-removal rule
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner`,
  `crates/engine/shamir-engine-query/src/query/read/aggregation`,
  `crates/server/shamir-server/src/engine/db_handler/repo_admin/tx_handlers.rs`).
- **Explicit NULL aggregate input is distinct from absent input on the wire.**
  For both aggregate variants, present JSON null / MessagePack nil becomes
  `Some(FilterValue::Null)` and is evaluated as a per-row literal NULL;
  absence retains the legacy `field`/All source. Literal-NULL SUM returns NULL,
  without changing the legacy field-input SUM identity. Sources:
  `crates/query/shamir-query-types/src/read/core/select.rs`,
  `crates/engine/shamir-engine-query/src/query/read/aggregation`.

- **One repository per transaction.** A transactional batch (or an
  interactive/open transaction) whose queries span more than one repo is
  rejected with `BatchError::CrossRepoNotSupported`. See the guard in
  `crates/engine/shamir-engine/src/query/batch/exec/batch_execute`
  (one-shot transactional batches) and the mirrored guard in
  `crates/engine/shamir-engine/src/query/batch/exec/interactive_tx.rs`
  (interactive/open transactions).
- **No savepoints / nested transactions.** A transactional sub-batch (a
  `Batch` op with `transactional: true`) nested inside an already-open
  transaction is rejected (`nested_tx_not_supported`). See
  `crates/engine/shamir-engine/src/query/batch/runner/query_runner`.
- **A WASM `Call` inside an open transaction is rejected.** A `Call`
  operation delegates to the `FunctionInvoker` with autocommit semantics —
  its writes would commit independently of the enclosing transaction,
  silently breaking atomicity. This is rejected explicitly
  (`call_in_tx_not_supported`) rather than allowed to run. See
  `crates/engine/shamir-engine/src/query/batch/runner/query_runner`
  (guard at lines 720-727).
- **Transactional DDL is not supported.** Admin operations (create
  table/index, schema changes, etc.) are always delegated to the
  `AdminExecutor` outside of any `TxContext` — they never run inside an
  open transaction's commit pipeline, transactional or not. See
  `crates/engine/shamir-engine/src/query/batch/runner/query_runner`
  ("Admin ops — delegate to AdminExecutor (no tx)").
- **Read-your-own-writes (RYOW), current behavior.** Streaming scans
  (`list_stream_tx`/`filter_stream_tx`) and the match-scans behind
  `execute_update_tx`/`execute_delete_tx` overlay a transaction's own
  staged `write_set` on top of the committed-store stream: a staged
  insert made earlier in the SAME transaction is visible mid-scan, a
  staged update yields the staged (new) bytes, and a staged delete is
  hidden even though the committed store still has the row. See the doc
  comments in `crates/engine/shamir-engine-table/src/table_manager/accessors/table_manager_streaming.rs`
  and the merge algorithm in `crates/engine/shamir-engine-table/src/support/test_seams/tx_scan_overlay.rs`.
  - **Residual limitation: no SSI predicate/range locking over streams.**
    A concurrent OTHER transaction's phantom insert into a range this
    transaction is scanning is NOT detected — full SSI predicate/range
    locking over a stream is a separate, harder problem and remains out
    of scope. See the "Streaming-scan SSI scope" doc comment at
    `crates/engine/shamir-engine-table/src/table_manager/accessors/table_manager_streaming.rs`.
    (One specific instance of this general gap — a concurrent insert
    racing a reverse-FK RESTRICT/CASCADE/SET NULL/ON UPDATE check — is
    now closed for the implicit/autocommit path via targeted Serializable
    isolation + footprint widening; see the `foreign_key` bullet in §2
    "Schemas" below for the closure and its residual scope.)
  - **`AsOf`/`History` temporal reads do not get the transaction overlay.**
    `read_as_of`/`read_history` in `crates/engine/shamir-engine-table/src/read/planning/read_temporal.rs`
    take no `TxContext` parameter at all — point-in-time historical views
    are exempt from RYOW by design (they answer "what did this look like
    at version/timestamp X", not "what does the current transaction see
    right now").

- **A refused batch of an interactive transaction has no savepoint.** If it
  staged anything, the whole transaction can only be rolled back
  (`tx_rollback_only`), including the earlier successful batches; see
  [the outcome reference](client-server-protocol-spec/TRANSACTION_OUTCOMES.md#a-refused-batch-in-an-interactive-transaction).
  Undoing only that batch would have to restore overwritten staged values,
  index operations, reservations and read tracking.

## 2. Schemas

- **One writer can exhaust the shared field-name dictionary.** All tables in a
  repository share durable names. Deleting rows or restarting does not reclaim
  those names. At the name or UTF-8 byte limit, new names are refused for all
  writers in that repository; exhausting the shared process budget affects all
  repositories in the process. Existing names remain usable. Monitor
  `ShamirInternerRepoNearCap` and `ShamirInternerProcessNearCap`. Both fire
  on the first evaluation showing at least 80% usage. Scraping, evaluation
  and delivery take time: the quota can run out before notification.

- **Rules given to `create_table` are enforced; earlier builds ignored
  them.** A table created with `schema` by an earlier build has no rules:
  apply them with `set_table_schema`. A new table has no index, so `unique`
  and a self-referencing `foreign_key` are refused at creation; add them
  after the index. A migration body cannot carry `foreign_key` or `unique`.
- **`default`/`auto_now`/`auto_now_add` apply to single-segment (top-level)
  field paths only.** A rule with a multi-segment path is rejected at DDL
  time with `nested_path_transform_not_supported` — the write path
  (`apply_defaults`/`apply_transforms`) only ever honors single-segment
  paths, so this DDL-time guard prevents a rule from being silently
  accepted and then silently ignored on every write. See
  `crates/engine/shamir-db/src/shamir_db/execute/admin_ddl/admin_schema.rs`.
- **`unique` constraint: single field only.** `unique` is a per-field
  boolean rule (`Option<bool>`); there is no composite/multi-field unique
  constraint. See
  `crates/query/shamir-query-types/src/admin/types/db/schema_ops.rs`.
- **`foreign_key`: single field, same-repo target only.** A foreign key
  references exactly one field in one parent table, and that parent table
  must live in the same repo — there is no cross-repo foreign key. See
  `ForeignKeyDto` in
  `crates/query/shamir-query-types/src/admin/types/db/schema_ops.rs`
  ("The parent table name (flat, same repo)"), and the FK semi-join
  primitive in `crates/engine/shamir-engine-table/src/support/validator_bound/validator_db.rs`.
  No composite FK, no deferred constraints, and no self-referential
  cascade exist either.
  - **A race on a foreign key ends in a conflict, not in a dangling
    reference.** When another transaction writes into the child table while a
    parent row is deleted or its key is updated, one of the two is refused
    with `tx_conflict`, whichever commits first. A single operation is retried by the server a limited
    number of times; in an explicit transaction the client repeats the whole
    transaction. This holds for `Snapshot` and `Serializable` alike.
- **Renaming a table with a bound declarative schema is rejected.** The
  auto-bound schema validator is registered under a name that embeds the
  table path, so a rename would orphan it; the guard refuses up-front. See
  `crates/engine/shamir-db/tests/rename_migration/renames/rename_table_e2e.rs`.

## 3. Indexes

- Persisted vector descriptors support the in-process HNSW backend only. Legacy metadata using removed backend ordinal 1 fails decoding; the engine create path writes only `InProcessHnsw` (`crates/engine/shamir-engine-table/src/table_manager/admission/domain/index_admission/write_domain_index_admitted.rs`).

- **Index identity is canonical bytes (identity v2); older binaries cannot
  open FTS or functional indexes written by it.** Regular and unique
  postings, FTS token postings and functional postings identify a value by
  its canonical encoding (the frozen codec in
  `crates/index/shamir-index/src/model/identity/`): the encoding itself when it is
  at most 256 bytes, otherwise `0xFF || BLAKE3-256(encoding)` with the
  encoding kept in the posting value. Every equality decision is made on the
  canonical bytes, so a crafted hash collision can no longer produce a false
  unique conflict or a wrong lookup hit, and functional Map identities no
  longer depend on insertion order. Residual risk: a BLAKE3-256 collision of
  two distinct long values is computationally infeasible; if one ever
  appeared it fails closed with an internal error instead of being treated
  as a duplicate.
  **Migration** is automatic and blocking on the first open after the
  upgrade, once per table, O(rows × indexes). The base family is marked by
  `_m.idx.idv` (= 2; the legacy `_m.idx.lfv` is no longer written) and every
  regular and unique definition is swept in both key namespaces and rebuilt
  in place from the data store; definitions are never dropped before the
  commit point, so a crash repeats the rebuild from scratch on the next
  open. FTS and functional descriptors are re-marked `Building` under
  metadata envelope version 2 and rebuilt by the existing
  restart-from-scratch path. A pre-upgrade WAL index operation replayed
  after the migration triggers a rebuild of that table.
  **Downgrade:** an older binary refuses a table with FTS or functional
  indexes written by identity v2 (envelope version 2). `DROP` those indexes
  with the new binary, or restore a backup, before going back; there is no
  downgrade command. An older binary rebuilds the base family itself and
  stamps the legacy marker, which makes the next new open migrate again.
  A functional index over a user scalar that is not registered at open ends
  `Failed` with a persisted reason; register the scalar and call `repair()`.
  Sources: `crates/index/shamir-index/src/base_index/infra/index_keys.rs`,
  `crates/index/shamir-index/src/fts/tokenizer.rs`,
  `crates/index/shamir-index/src/backends/functional_backend.rs`,
  `crates/index/shamir-index-core/src/model/meta/persistence.rs`.

- **Some sorted-index shortcuts run only where the index gives a scan's rows.**
  Rows without the field, and nulls, have no place in an index page. A `LIMIT`
  page with `NULLS FIRST` (the descending default), and a short page with
  `NULLS LAST` (the ascending default), come from the index only when every row
  is known to hold a value. For an index loaded at start the server checks this
  once, on the first such page, by reading the table while writers wait. A table
  with a row without a value is not checked again, and such pages scan it, until
  the server restarts or the index is created again. A schema rule does not
  replace the check. An as-of page uses the index this way only if the check
  ran before anything was written after the pinned version. `min`/`max` use the
  index when it holds one kind of value (numbers, texts or booleans) besides
  nulls. Source:
  `crates/engine/shamir-engine-table/src/read/planning/read_ordered.rs`.
- **Orders with no defined answer.** A scan treats a number against a text or a
  boolean, and arrays, objects and `NaN` against anything, as equal, so `ORDER
  BY`, `min` and `max` over such mixtures depend on row order, and an index may
  order them differently. A decimal compares with a float through `f64` (a record
  holds a decimal as text, so only computed values meet this).
- **`DISTINCT` with `ORDER BY` on plain rows sorts before it removes
  duplicates**, so it holds every matching row in memory.
- **`unique` and `sorted` are mutually exclusive on the same index.**
  Creating an index with both `unique: true` and `sorted: true` is
  rejected. See
  `crates/query/shamir-query-types/src/admin/types/ddl/index_ops.rs`.
- **Search scores are not returned.** Rows come best match first, without the
  score.
- **`fts` is ranked only where the index answers it** (alone, or joined with other
  conditions by `and`). Elsewhere rows are read one by one and are not ranked;
  their words are still compared as the field's `fts` index compares them.
  Words are compared as written, without word endings, on a field with no `fts`
  index, in a `$cond` condition and in the filter of a live subscription.
- **Old `stemmed_*` indexes are not detected.** An index filled by a build that
  cut words only at spaces keeps its old entries until it is dropped and created
  again.
- **The `unicode` tokenizer now keeps an attached combining acute accent
  (U+0301) inside a word instead of splitting the word there; n-gram indexes
  still split a word at the mark; whitespace and `stemmed_*` tokenizers are
  unchanged.** Nothing marks an old `unicode` index as such: one filled by an
  earlier build keeps its split entries until it is dropped and created again.
  Tokens are compared as written, without Unicode normalisation: composed and
  decomposed forms of the same word are different tokens.
- **Titlecase letters did not fold in word tokenizers.** A letter such as
  `ǅ` (U+01C5, category Lt) is not `is_uppercase()` but lower-cases to `ǆ`
  (U+01C6); earlier builds left a word holding only such letters unchanged,
  so a document written as `ǅungla` was not found by the query `ǆungla`.
  Word tokenizers now fold through `char::to_lowercase` per character.
  Nothing marks an affected index as such: a `whitespace`, `unicode` or
  `stemmed_*` index filled by an earlier build keeps the old titlecase
  tokens until it is dropped and created again. N-gram indexes were
  unaffected.
- **A vector index with SQ8 compression skips online compaction: deleted and
  replaced nodes are invisible to search but keep occupying graph memory.**
  A restart does not reclaim those nodes if it restores a valid snapshot; an
  actual rebuild clears them. On churn-heavy workloads plan to drop and
  recreate the index during a maintenance window (index builds block
  writers), or use plain HNSW, which can compact automatically.
  Vectors are stored twice: each live vector is held both in the HNSW
  graph and in a lookup map — roughly 8 × `dim` bytes per live vector
  plus 4 × `dim` bytes per tombstone, excluding graph, map and allocator
  overhead (see `docs/guide-docs/guide/06-search.md` §11). This accounting
  applies to the non-quantized f32 graph, not the fitted SQ8 payload.
- **The online HNSW graph and metadata snapshot is collected without
  stopping writers, so a restored snapshot can disagree with the records.**
  After a restore the graph may lag the last committed writes: searches
  can miss recently inserted rows or, when the graph is inconsistent,
  miss candidates or return wrong nearest-neighbour results.
  Some of the missing writes are repaired by delta replay; no permanent
  loss of a committed row has been confirmed, but a snapshot alone is not
  a durability guarantee. A record without any vector makes the start rebuild
  the index by itself. If searches after a restart disagree with what the
  table holds, check the records themselves, then drop and recreate the vector
  index: it is rebuilt from the records. See
  `docs/dev-artifacts/design/vector-snapshot-consistency.md`.
- **Ranked search reads every entry of each query word.** The entries are not
  counted in the rows a request examined and have no limit of their own; a query
  holds at most 1024 different words.
- **One vector index per table.** DDL refuses to create a second vector
  index on a table that already has one, regardless of field or
  dimension — `staged_vectors` in `TxContext` keys by table token (not
  index), and post-commit `promote_vectors` fans the same batch of
  vectors out to every vector backend on the table, so two indexes with
  different `dim` would cause a `DimMismatch` on promote. See
  `docs/guide-docs/guide/06-search.md:168-177`.
- **No partial indexes, no TTL indexes, no geo indexes.**
- **A crash during an index2 (`fts`/`functional`/`vector`) build always
  re-does the O(N) backfill on the next table open, even if the crash
  happened at 99% completion.** The next open finds the index marked
  `Building`, drops the partial postings and builds it again without operator
  action; nothing is resumed from a checkpoint. A `ranked` FTS index also
  reads every row on each open, crash or not (§11).
- **`CREATE INDEX` of the unique, sorted, FTS, functional and vector kinds
  blocks all writers of the table until the build ends.** On a large table that
  is a write outage, not a pause. The sorted build took 20.6 s at 1,000,000
  rows; the other kinds have no current measurement at that size (§11). The
  regular (hash) kind builds online: see the next bullet.
  Other tables of the repository stay readable, including those not opened yet
  (they are opened one at a time during the build); writes that need the
  repository itself, such as another DDL, wait for the build.
  - **The unique family additionally materializes the whole table into memory
    (O(table) peak memory).** The regular family streams; the unique family
    materializes the whole table (`Vec`) before one `set_many` — duplicate
    detection needs global knowledge, and a sound bounded-memory rewrite is a
    separately-scoped task. See `create_unique_index_body`
    in `crates/engine/shamir-engine-table/src/table_manager/operations/table_manager_index_mgmt.rs`.
  - **Operational recommendation: run `CREATE INDEX` (unique/sorted/index2) on
    large tables during a maintenance window.** There is NO server-side per-DDL
    timeout, and every SDK and the shell wait for a request that carries an
    index build without a deadline of their own. A request deadline set on the
    connection (`requestTimeoutMs` in TypeScript and Node,
    `ConnectOptions::request_timeout` in Rust) does apply to it: one shorter
    than the build ends the wait with an unknown outcome while the build runs
    on.
  - **Progress visibility + post-crash recovery.** The backfill now emits
    periodic `log::info!` progress lines (rows processed so far, elapsed time)
    so an operator watching logs can confirm the DDL is progressing, not hung.
    A `Building` index left behind by a crash or a cancelled build is surfaced
    by `TableManager::verify()`/`doctor::repair()` — `verify()` reports
    it as unhealthy with a diagnostic message, and `repair()` rebuilds it from
    scratch. For the regular/hash family specifically, `repair()`'s rebuild
    still uses the whole-barrier path (see the next bullet's note on
    `doctor::repair()` scope) — only the interactive `create_index` DDL got
    the online-build treatment.
- **Only regular (hash) indexes are built online.** Writers are held for a
  short final step, not for the scan: at 50,000 rows the build took about 32 s
  and writers waited 0 ms (`f78_writer_latency`, 2026-08-10). Tables without a
  changefeed (system tables) and `doctor::repair()` still hold writers for the
  whole build. A crash leaves the index `Building`: it is never used half
  built, and it is not resumed.

- **`repair()` holds writes for its whole run.** While it runs, reads of a
  regular or sorted index being rebuilt scan the table. If it fails or the
  process stops, that index stays `Building`: no definition is lost, reads keep
  scanning, and only another `repair()` makes it usable again. A unique index
  keeps its entries throughout; duplicate values make `repair()` fail with the
  index unchanged.

## 4. Subscriptions

- **A subscription cannot name a field no record has yet, unless the account
  may write.** A subscription is compiled once, so the clients refuse it with
  `unknown_field` (naming the field) instead of subscribing to something that
  would never match; this covers source filters and every name in a `deliver`
  body, a resumed or repeated subscription included. Write one record with the
  field first, or subscribe as an account that may write (it registers the
  name). The server refuses the reserved absent ids (2^63 and above) with
  `unknown_field_id`. One-time reads of such a field keep matching nothing.
  Sources: `crates/client/shamir-client/src/interner_cache/named/execute.rs`,
  `crates/client/shamir-client-ts/src/core/support/dictionary/numeric/session.ts`,
  `crates/server/shamir-server/src/engine/db_handler/handlers/subscribe_prevalidate.rs`.
- **Best-effort delivery; a supported subset of filter shapes only.**
  Subscription filters only support
  `Eq, Ne, Gt, Gte, Lt, Lte, In, NotIn, IsNull, IsNotNull, Exists,
  NotExists, And, Or, Not`; anything else (`like`, `ilike`, `regex`,
  `contains`, `contains_any`, `contains_all`, `between`, `field_eq`,
  `fts`, `vector_similarity`, `computed`) is rejected at grant time with
  `subscription_filter_unsupported_operator`. See §7 ("Grant rejections")
  in
  [`client-server-protocol-spec/SUBSCRIPTIONS.md`](client-server-protocol-spec/SUBSCRIPTIONS.md#7-grant-rejections).
- **Live ordering is journal-authoritative per repo.** Healthy subscriptions
  with available history emit nondecreasing commit versions (multiple record
  frames may share a version); broadcast lag triggers journal recovery, not
  an automatic Gap. A journal gap or read failure terminates the subscription.
  Initial snapshots use one read-only Snapshot transaction per repo at cut S;
  version-zero frames precede Ready, and live journal delivery starts strictly
  after S, without snapshot/live handoff duplicates. Snapshot failures terminate
  without Ready. Delivery adds journal-writer latency; no delivery acknowledgement or
  exactly-once guarantee exists across disconnects, and a crash can still
  lose the journal tail (S5c).
- **No durable offsets / resume tokens.** A missed range surfaces as a
  best-effort `gap` push (§9 of the same doc); there is no
  client-presentable resume token that guarantees exactly-once replay.
- **Chronic push backpressure closes the subscription.** Required Event,
  Ready, and Gap frames hold their exact framed bytes in the reply byte
  budget, under the session's share, from the first enqueue attempt through
  queue retries until the write completes or the queued message is
  discarded. Retry timing is unchanged: up to `SLOW_CONSUMER_THRESHOLD`
  attempts (100), with 5 ms between attempts — 495 ms of retry sleep per
  frame, plus executor scheduling latency. If the reservation cannot be
  made, the frame is dropped immediately and the existing slow-consumer
  shutdown path runs; on retry exhaustion the bridge offers
  `slow_consumer`, then `closed`, until the queue takes them or the
  connection ends, and tears the subscription down. The temporary
  framing/encoding copies made while
  wrapping a frame stay outside the ledger. No event is silently dropped
  while the subscription stays open; the client must reconcile out-of-band
  and re-subscribe. See
  `crates/server/shamir-server/src/engine/subscriptions/flow/push.rs` (bounded retry)
  and `crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs`
  (the end of a subscription).
- **A large journal event can end a subscription before frame delivery.** A whole
  event larger than the repository journal page's 16 MiB byte budget normally fails
  before delivery: the subscription ends with `closed` alone, without version or
  reason. This repository-wide read failure affects other subscribed tables and both
  `records` and `keys`; resuming repeats it, and lowering the event-count/page limit
  does not help. `changes_since` hits the same uncoded read failure (#2855); asking
  for fewer events does not help. This differs from a record that reaches the push
  frame check but is too large: only that subscription ends with a versioned `gap`,
  `result_too_large`, then `closed`. An oversized initial-snapshot row has no version.
  A transactional reactive batch may refuse before commit; non-transactional reactive
  effects may already have happened. These outcomes do not close the connection.

## 5. Replication

- **Experimental; not for production data.** Pull-based, async,
  single-leader replication is intended for read replicas, not clustering/HA.
  **`ReplMode::ReadOnly` is not enforced:** a follower accepts local writes.
  See [`guide/08-interconnect.md`](guide/08-interconnect.md).
- **One transaction's journal event must fit one reply.** The leader accepts
  transactions of up to 64 MiB, but a Pull reply is at most 16 MiB. A follower
  cannot pass an event larger than that (a mass `UPDATE`/`DELETE`, or many large
  rows in one transaction): the leader answers `ResultTooLarge`, the follower
  keeps its data and its `active` state, retries, and after repeated failures
  says so in `status_message`. There is no chunked transfer and no limit at
  commit yet, so on a replicated repository split large writes into smaller
  transactions; a follower already stopped there needs a new seed.
- **Replicated map field ids are translated, not shared between interners.**
  Pull envelopes carry per-event id-to-name bindings; apply preflights referenced
  ids, persists follower-local bindings, and rewrites Put payloads before apply.
  Missing or conflicting bindings are rejected rather than decoded under wrong
  names. Sources: `crates/engine/shamir-engine-tx/src/replication/replicated_event.rs`,
  `crates/engine/shamir-engine/src/tx/apply_replicated.rs`.
  Existing cross-interner/next-hop coverage:
  `crates/engine/shamir-engine-tx/src/tests/replication/interner_durability/replication_interner_tests.rs`
  (source inspected, not executed here).
- **Creating, dropping and renaming tables is not replicated; a replaced source
  table stops the follower.** Each event names the incarnation of the table it
  wrote, and the follower records which one its own table of that name follows.
  When the source one changes while the follower's table is the same, nothing of
  the new table is applied, the subscription takes the state `table_replaced`
  with the reason in `status_message`, and reads stay available. Drop and
  re-create the table on the follower, then `Resume`. Limits: a source or journal
  entry without an incarnation (older versions) is applied by table name, as
  before; the first incarnation a follower table sees is the one it follows, so a
  replacement that happened before the follower recorded any is not detected if
  no change of the earlier table is left to read (a follower upgraded to this
  version, or one installed from a seed); the subscription's `status_message`
  names the tables taken on trust, until they are re-created or the replica is
  seeded anew. A source `RENAME` also gives the table a
  new incarnation, and rows that moved with it are not in the journal. See
  [`guide/08-interconnect.md`](guide/08-interconnect.md).
- **What stops a follower, and what it retries.** Only a proven difference ends
  a subscription: another leader lineage or history epoch, a schema digest that
  differs from the seed's (seeded followers only), or a listing without
  identity. A regressed leader epoch ends only the current run: the subscription
  is started again within seconds and then follows the epoch it finds. A wrong leader key does not end it (see below). A
  failed Hello (transport
  error, any error reply, or a reply that does not list the repository) is
  retried with back-off and reported in `status_message` after 10 attempts.
  After a lost connection the follower opens a new session and sends a Hello
  before it pulls. A leader leaves a repository it cannot describe out of the
  Hello and still serves the others.
- **The live schema digest covers every rule.** `default`, `auto_now`,
  `auto_now_add`, `foreign_key`, `scalar` and `transform` rules still cannot be
  exported into a seed, but no longer make the leader's Hello and Pull fail. The
  digest of a schema without them is unchanged, so followers seeded earlier are
  not affected. A rule of that kind added after a seed changes the digest, and
  the seeded follower stops with `seed_wrong_schema` (state `resync_required`);
  it could not be served at all before. Unseeded followers do not compare it.
- **Upstream identity pinning.** `[replication].upstream_pins` maps a normalized upstream address (so `tcp://`, `tls://` and bare `host:port` identify the same key) to a list of 64-hex SHA256 hashes of the leader Ed25519 public key. Configured pins are the only durable, verified enrollment, and are checked before the password is proven (so is a learned one on reconnect). Without one, the first successful connection in each process is trusted (TOFU), logged at `warn` with a ready-to-paste enrollment line, then enforced for the rest of that process; learned pins are not persisted and must be re-learned after every restart. The leader logs its own identity pin at `info` on boot for out-of-band comparison. A key that does not match never receives the password proof and does not end the subscription: it is retried with back-off and shown at once in `status_message` (`leader key mismatch: ...`, with the presented key). If the leader's key really changed, confirm the new one out of band, set it in `upstream_pins` and restart the follower. A leader's key is replaced only offline, with `replace-server-key` for a stolen key, without an overlap ([compromise recovery](client-server-protocol-spec/IMPLEMENTATION_GUIDE.md#53-утёк-ключ-личности-сервера-или-server_meta)). Sources: `crates/server/shamir-sync/src/sync/replication/transport/prod_factory.rs` and `crates/server/shamir-sync/src/sync/replication/transport/config/replication_config.rs`.
- **Follower secondary indexes are unsupported and fail closed.** An event
  touching a table with any index (hash, unique, sorted, FTS, functional or
  vector) is rejected before any data or version is applied; the typed
  rejection names the table and index. Index maintenance is a later project.
  **`COUNT(*)` on a follower:** each table's final operation per key is
  compared with its current pre-image, and the new count is written in the same
  atomic batch as the data. After an unclean stop the table is counted once.
- **DDL, schema and metadata are not replicated; only transaction data
  writes are.** Create the same databases, repos and tables on the follower
  first; **do not create secondary indexes there**. A missing follower repo
  causes backoff with `ReplError::UnknownFollowerRepo`
  (`crates/server/shamir-sync/src/sync/replication/follower_loop`). An
  event touching a missing table, an indexed table or a table without a version
  store is rejected before version allocation; the subscription stops in the
  state `schema_refused`, without quarantine and without advancing the
  bookmark, and continues on `Resume` after the schema is repaired.
  `CREATE INDEX` on a subscribed repository is refused; the check is not
  atomic with a subscription being created at the same moment. For the same
  reason a follower without a seed cannot take tables whose rules need an
  index (`unique`, foreign keys). The seed export refuses foreign-key (and
  `references`) rules outright (`UNPORTABLE`,
  `crates/server/shamir-sync/src/sync/replication_seed/export/schema_as_names.rs`)
  and excludes the indexes such rules need.
  Sources:
  `crates/engine/shamir-engine/src/tx/apply_replicated.rs`,
  `crates/server/shamir-sync/src/sync/replication/follower_loop`.
- **Journal pulls preserve settled version order; cold recovery reconciles
  events from surviving WAL before serving.** Pulls capture the contiguous
  completion watermark W and confirm a writer barrier before returning
  ascending events `<= W`; a stalled writer can return an older safe prefix
  (`crates/engine/shamir-engine/src/repo/instance/repo_instance.rs`). The persisted
  clean horizon J is loaded from `__changelog__`; absent J is treated as zero,
  while read/decode errors fail the open
  (`crates/engine/shamir-engine-repo/src/journal/changelog_store.rs`). For each
  surviving v3 WAL entry above J, cold reconciliation inserts its derived
  event if absent; identical persisted bytes are idempotent, while differing
  bytes fail closed. A v3 entry with an event header that derives no event is
  eventless and creates no gap. Old-format/unknown entries and missing
  evidence may require a minimal conservative gap; evidence may be
  insufficient to distinguish an unserved lost commit from a version that
  could have been served, and no granular downstream receipt proves otherwise.
  H is the recovered marker/surviving-WAL gate floor, not a scan of history.
  Cold recovery flushes journal changes and the recovery floor before
  persisting J = H, and refuses open on reconciliation I/O/decode errors.
  Therefore an unclean stop alone does not certify `[J + 1, H]` or require a
  reseed. Successful clean shutdown quiesces commits, flushes data and records
  J only after W = H
  (`crates/engine/shamir-engine/src/repo/instance/repo_instance.rs`). GAP and J
  writes cross an explicit flush boundary; recording J first flushes earlier
  journal writes (`crates/engine/shamir-engine-repo/src/journal/changelog_store.rs`).
  During runtime, before each local sealed-WAL truncation, the drainer samples
  settled W, reserves and flushes a recovery allocation floor at least J, then
  flushes events/gaps and advances J. A checkpoint error prevents unlink. The
  retained-byte cap is measured on sealed segments; `refuse_writes` rejects
  new admissions until successful truncation brings retained bytes under the
  cap. `declare_gap` persists a real GAP where possible but does not evict WAL
  whose data/history is not known safe; a failed journal writer falls back to
  refusal. Memory/hybrid WAL bypass these controls. Runtime orphan replay is
  implemented, and a channel-full journal (4096 slots) no longer produces an
  unavoidable replication GAP (S5c-X PR5b): the version goes into an
  in-memory repair-pending set (`shamir_tx::changefeed::RepairPending`) and
  the background drainer re-enqueues the event rebuilt from the retained WAL
  entry once the channel has room, with journal-writer barriers and the
  clean-horizon checkpoint ceiling clamped below the oldest repair-pending
  version so no bounded reader silently skips it. Repair-pending state is in
  memory only: an unclean shutdown with versions still repair-pending falls
  back to cold reconciliation from the WAL on restart, which rebuilds those
  events. A repair is impossible once the WAL segment is gone — the retention
  policy (`refuse_writes` / `declare_gap`) still wins when its policy says so
  — and such existing gaps are not cleared by cold reconciliation. Followers have no WAL: since PR6c their cold start certifies through the
  journal horizon J in the bookmark record and marks only the in-flight batch
  (`in_flight_range`) as an uncertain GAP; an unknown J keeps the conservative
  whole-window fallback. Since PR6b-2 the follower apply path is receipt-protected
  (RESOLVED by PR6b-2c): an ordinary I/O failure pauses the batch and the next
  pull resumes the SAME receipt with the identical local allocation — no extra
  versions, no lost counters, no new gaps — so the in-flight batch no longer
  requires a reseed; only corruption/ambiguity stays terminal
  (reopen/quarantine). v1/v2/u64 bookmarks and floor-evidence states are
  REFUSED with the typed `DbError::FollowerStateRefused`
  (`LegacyBookmarkFormat`/`MalformedBookmark`/`LegacyFollowerState`) at open
  and first admission; no migration tooling is provided, so the affected
  subscription must be stopped and the follower reseeded through the existing
  seed/reseed workflow (see the follower receipt bullet below). Live
  subscriptions deliver from this same journal
  (broadcast is only a wake-up hint); a certified gap terminates a subscription
  (see the live-ordering bullet in section 4 and
  `crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs`).
- **Follower applies are receipt-protected (PR6b-2c), with residual limits.**
  Retry convergence: an ordinary I/O failure pauses the batch (keeping its
  paused write reservation) and the NEXT PULL RESUMES THE SAME RECEIPT with the
  identical local allocation — no extra versions, no lost counters, no new
  gaps. Pipeline per chunk: Prepared receipt + allocation reservation +
  bookmark-v3 pointer, ONE atomic batch (history rows/timestamps + absolute
  counters + downstream journal records + receipt → Materialized), read-back +
  checkpoint of bookmark+J with receipt retirement in the same batch, then
  publish + broadcast. Corrupt identity/pointer, decode errors, and
  double-Uncertain stay terminal (reopen/quarantine); ordinary failures no
  longer set `requires-reopen`. Activation: WAL-less follower + backend
  `supports_atomic_batch` + a valid bookmark v3 record — fresh adoption and
  seed installation write the v3 baseline before service, and durable follower
  provenance IS that v3 record; v1/v2/u64 bookmarks and floor-evidence states
  are refused with the typed `DbError::FollowerStateRefused` at open and first
  admission, no migration tooling exists, and the operator reseeds.
  Persistent backends without the capability are rejected with
  `AtomicBatchUnsupported` before allocation (wrapper/hybrid backends
  excluded). The leader commit path and the non-follower apply path are
  UNCHANGED; the follower apply path gains one receipt write + one atomic batch
  + one checkpoint sync per batch, cut at `MAX_RECEIPT_EVENTS`
  entries or `TARGET_RECEIPT_BYTES` (8 MiB) rather than weakening atomicity; one
  transaction is never split, so its receipt may be larger, up to
  `MAX_RECEIPT_BYTES` (128 MiB). Limits that REMAIN:
  admission is the repository write-domain permit (DDL and local writes are
  excluded for the pipeline's whole run, and a paused reservation rejects
  ordinary admission with `RepoWriteError::Reserved` until the receipt
  resolves); ts keys mirror `MvccStore` `TS_TAG` handling; the
  `confirmed_through` race note is inherited from the barrier contract; the
  index/vector rejection above (and no posting/vector exactly-once claim) is
  unchanged. See `docs/guide-docs/follower-journal-durability.md` and
  `crates/engine/shamir-engine/src/tx/follower_durability/receipt/`.
- **The changefeed journal is cut** by age (7 days) and size (1 GiB) per
  repository (`durability.changelog_retention_max_age_secs` / `_max_bytes`).
  A replica behind the cut gets `gap_at` and has to be seeded anew; a journal
  hold does not survive the size limit. The positions of pulling replicas are
  held in memory. The cut runs with the repository's background task, which
  starts with its first write after a server start: until then nothing is
  removed.
- **Detected gaps stop replication, but `Resume` does not repair data.**
  When the leader reports a `gap_at` at or after the requested `from_version`
  and confirms it (`gap_first`/`gap_through` or the journal floor),
  the loop stops before applying the response's events with
  `ReplError::JournalGap`; the supervisor marks the subscription
  `resync_required`, visible via `ReplicationStatus`/`ListSubscriptions`.
  See `crates/server/shamir-sync/src/sync/replication/follower_loop`,
  `crates/server/shamir-sync/src/sync/replication/supervisor` and
  `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_replication.rs`.
  There is **no automatic snapshot/reseed**. While the subscription is
  quarantined (`resync_required`), the destination is also EXCLUDED FROM
  ORDINARY READS (S5c-X PR8b): client reads (get/query/scan, including
  temporal AsOf/History read ops) of any repo covered by that
  subscription's Pull streams fail closed with the typed error
  `BatchError::ResyncRequired` (stable wire code `resync_required`,
  non-retryable), and local changefeed/journal pulls
  (`read_changelog_bounded`, the local subscriber bridge) fail with
  `DbError::ResyncRequired` — the consumer must reseed, not keep tailing
  stale state. Pull returns `resync_required` (32) at admission or journal
  read and `replication_destination_quarantined` (55) if quarantine is
  detected at the final check before replying. Status, `ReplicationStatus`/`ListSubscriptions`
  (which already echo `state` and `status_message` verbatim), DESCRIBE and
  other admin ops stay readable so the operator can see why; the
  quarantine lifts only through the operator path: the row carries a durable
  `quarantined` marker (plus the `resync_from_receipt` baseline), so plain
  admin `Resume` — and even `Pause`/`SetProfile` — of a quarantined
  subscription are refused with the typed `resync_required` error; the
  quarantined subscription cannot be dropped without an explicit
  confirmation (wire field `confirm_quarantine`, default `false`: Rust
  builder `.confirm_quarantine()`, TypeScript/Node `{ confirmQuarantine:
  true }`, shell `--confirm-quarantine`); without it the drop is refused
  with `replication_destination_quarantined`. With the confirmation the
  drop succeeds and EVERY destination the subscription covered is released
  (each becomes an ordinary repository, unless independently quarantined by
  another subscription): its data stays on disk and reads as ordinary data,
  but nothing proves it current - do not promote it without verifying
  against the source. The detached repository keeps no usable follower
  seed provenance (the receipt/bookmark are detached at the drop
  checkpoint), so it cannot Resume again; recovery by replacement seed is
  independent and still goes into a NEW follower data directory (the
  installer refuses an existing ordinary destination repository/database),
  which creates a FRESH
  paused subscription bound to the new `seed_receipt`,
  then `Resume` that fresh row, per the
  runbook.
  Runtime clean-horizon checkpoints
  bound the retained local WAL; retention enforcement follows the configured
  refusal or conservative GAP policy. PR4 cold reconciliation means an
  unclean crash alone no longer implies reseeding: a seed is needed when the
  residual certified gap intersects the follower bookmark/next required
  version, or a separate divergence requires replacing follower state. A gap
  can still result from unknown legacy WAL, missing evidence (including WAL
  removed after a retention `declare_gap`), or other unrecoverable loss; exact
  provenance is not always available. `Resume`, clean shutdown and recreating
  the subscription do not clear an existing persisted gap. Full replay from
  zero works only against a gap-free source lineage. To recover, stop
  replication and writes, preserve an offline backup, rebuild a new source
  lineage from authoritative logical data with the same schema, recreate empty
  followers and subscriptions, and replay that new journal. Alternatively use
  a verified, matching follower data image AND its upstream bookmark through
  the affected horizon; an arbitrary older backup or a bookmark advanced
  without the matching data is not a repair. There is no built-in operator
  command for atomic snapshot-plus-bookmark seeding. What IS built in
  (SEED-2..5, offline R2-lite) is a STOPPED-source operator runbook, not an
  online snapshot: `replication-seed-export` / `-verify` / `-install` move the
  leader's logical state at a settled version `V >= certified_gap.through`
  into a NEW follower repository with a paused, receipt-bound subscription,
  and validated `Resume` starts the first pull at `V+1`. The export leaves a
  time-limited journal hold on the leader so that retention does not overtake
  the loading follower; an interrupted install continues, an interrupted export
  starts over (runbook:
  `guide/09-seed-recovery.md`; format:
  `guide-docs/architecture/SEED_FORMAT.md`). It does NOT replicate DDL (schema
  divergence is refused), does NOT seed secondary indexes, is Unix-only,
  whole-repository-scoped, requires the leader to be stopped, recovers NOTHING
  the leader itself could not recover, and is not an automatic reseed,
  promotion, or full-server recovery. The CI certification kills leader
  PROCESSES (SIGKILL) and proves process-crash behaviour only — not power-loss
  guarantees.
- **The identity fence is universal but is detection, not repair.** Since
  S5c-X PR7 every subscription (seeded or not) records the leader's
  `(lineage, history epoch)` at first contact and stops terminally
  (`seed_wrong_identity` / `seed_wrong_history_epoch`, recorded and
  observed identities as structured `recorded_identity` / `observed_identity`
  in per-repository `ReplicationStatus`) when a later Hello/Pull reports
  a different one — including a restarted `in_memory`/`hybrid` leader,
  which mints a new lineage at every start because its `__tx__` is
  RAM-only. This stops silent history swaps; it does NOT repair the
  follower's data — recovery stays the operator runbook above, and since
  PR8b ordinary reads and local changefeed pulls of the quarantined
  destination are refused (`resync_required`) — replacing the follower in
  a SEPARATE directory does not lift the OLD directory's quarantine: only
  an explicit `confirm_quarantine` `DROP` releases the old destinations
  (unless another subscription still owns them). The confirmed drop
  finishes any outstanding receipt first; part of it may already be
  persisted, and a receipt that cannot be finished prevents deleting the
  subscription — remedy the cause and retry. On success the
  repository becomes an ordinary writable one, with its stale data NOT
  repaired and the follower's seed provenance (receipt, bookmark) not
  preserved. Replacement-seed recovery is independent of the drop:
  install + Resume as described above. Pre-PR7
  subscriptions adopt the first observed identity once (one WARN line).
  Identity lives in the actual advancing bookmark value and is preserved on
  every advance. Missing identity fails closed even on first contact; no
  production disable switch exists. Seed receipts retain stricter schema checks.
- **Under `replication_serve: completed_reseed` the speculative tail may be
  retracted — by design.** This mode serves `min(confirmed, W)` — the
  completed prefix WITHOUT the R clamp — so pages may include observations
  that a later unclean-restart recovery retracts. The guarantee is
  "safe convergence, not lossless replication: speculative observations may
  be retracted, and an unclean restart conservatively costs a reseed even if
  the bytes survived." See `guide/07-operations.md` for the
  lifecycle/epoch model (`Armed` record, clean-shutdown `Clean`
  certificate, recovery completes privately before service is admitted).
- **Under `completed_reseed` an unclean restart costs a reseed even when the
  bytes survived.** On open, an `Armed` record with no later `Clean`
  certificate durably increments `history_epoch` (checked add; a failed
  bump/flush or overflow blocks admission) and invalidates the old
  replication continuity while the lineage stays STABLE. The conservatism
  is deliberate: a served speculative page that later recovery retracts
  must never look converged to a follower.
- **In-memory and Hybrid repositories cannot do better than
  `completed_reseed`.** Nothing survives a restart (the identity store is
  RAM-backed, so every reopen — clean or not — mints a new incarnation /
  new lineage), so they may serve replication only with explicit
  `completed_reseed`; an admin `set_durability` of `wal_commit: synced` on
  them is IGNORED (silently downgraded to `buffered` via `for_wal_backend`,
  with one warn line per open). Under `durable` mode shutdown writes no
  `Clean` certificate. The only ephemeral-backend rule PR8 adds is that
  explicit `completed_reseed` is required at publication time.
- **Connected followers learn of a `history_epoch` bump only on their next
  fenced pull.** The PR7 fence runs at Hello and before every Pull (before
  any decode/apply), so until that next fenced pull a follower keeps its
  old bookmark and its previously served speculative pages: this mode
  advertises speculative consistency, not linearizability. A refused
  bookmark marks the subscription `resync_required` (counter
  `shamir_repl_resync_required_total`) and it stays quarantined: replacing
  the follower in a SEPARATE directory does not lift the OLD directory's
  quarantine; only dropping the subscription with the explicit
  `confirm_quarantine` confirmation releases the old destinations, unless
  another subscription still owns them (and since PR8b ordinary reads
  and local
  changefeed pulls of the destination fail with `resync_required` while it
  lasts); ordinary writes of a shared destination stay blocked only while an
  unresolved reservation from an interrupted apply exists — the LAST
  confirmed drop finishes the outstanding receipt first (applied versions
  and a verified journal suffix survive; allocations proven never written
  settle as aborted) and then retires the seed provenance; legacy peers omitting lineage/epoch
  identity are refused (`MissingIdentity`) and never adopted. Sources:
  `crates/server/shamir-sync/src/sync/replication/identity_fence`,
  `crates/engine/shamir-engine-repo/src/meta/repo_identity.rs`,
  `crates/engine/shamir-engine/src/repo/durability_policy/`.
- **One owner per repository; the bookmark lags the data at worst.** The
  supervisor admits one owner per `(db, repo)`: a second subscription
  covering the same repository is marked terminal `duplicate_owner` at
  start (`supervisor/start.rs`). The receipt pipeline materializes data,
  counters, local journal and the receipt in ONE atomic batch, then a
  separate later checkpoint writes bookmark+J and retires the receipt
  (`follower_durability/receipt/`): a crash between the two costs at most
  a re-read of the same batch, never a bookmark ahead of the applied data.
- **Live-replica tracking is nominally capped, first-come, and per
  repository.** Positions of pulling replicas are held in memory per
  repository, to a nominal threshold of 1024 entries (the count check and
  insert are not one step, so concurrent starts can overshoot),
  each forgotten after 600 s without a pull; a replica past the threshold
  silently holds nothing and the journal's age limit no
  longer waits for it. The id is taken from the pull request, so one
  replication account can occupy the places for 10 minutes; there is
  no per-account quota (`durability_handle/live_replicas.rs`).
- **`leader_epoch` is always 1; the lag metric is the last observed
  value.** No production code path raises the epoch (only tests do), so
  the VR-style stale-leader branch is unreachable; what fences a stale or
  recreated source is the lineage/history-epoch identity fence (above).
  `shamir_replication_lag_versions` is recomputed only on a
  successful pull, so during an outage it does not grow; alert on
  `ShamirReplicationStreamDown` instead.
- **Publications do not filter what is served.** Pull is authorized by
  the `replicator` flag of the account (or superuser) plus `Read` on the
  repository; the leader does not consult publications. Deleting a publication
  stops no
  replica at once; a seeded follower notices only at its next seeded
  validation (Resume/Hello checks).
- **Unseeded followers cannot take index-based rules.** `unique` and
  foreign-key rules need an index, and indexes under a subscription are
  refused (`replication_destination_bound`); the seed export refuses
  foreign-key (and `references`) rules outright and excludes the indexes
  such rules need (see `guide/09-seed-recovery.md` section 8).
- **No on/off switch.** The follower `SubscriptionSupervisor` always boots and
  the leader-side `ReplRequest::Pull` is served to any superuser/replicator
  session (`crates/server/shamir-server/src/boot/config.rs`,
  `crates/server/shamir-server/src/engine/db_handler/handlers/repl_handler.rs`). Replication is
  inactive until subscriptions and replicator credentials exist — it is not
  disabled by a flag.

## 6. Results

- **A result is built whole on the server.** `QueryResult.records` is one
  vector, returned at once. Cursors (`CreateCursor`, `FetchNext`,
  `CancelCursor`, see
  [`client-server-protocol-spec/CURSORS.md`](client-server-protocol-spec/CURSORS.md))
  bound what travels and what the client holds. A later page of an unordered
  cursor (no `ORDER BY`, grouping, `DISTINCT`, aggregate or `countTotal`)
  starts after the last row of the previous one, and a cursor ordered by one
  indexed field reads only its page until a concurrent write changes that
  index. Every other cursor scans the pinned version again for each page.
  Costs by table size are in
  `docs/dev-artifacts/ops/CAPACITY_PLANNING.md`, "Index & cursor sizing".
- **Result-size and connection caps (current defaults).** A batch
  response is clamped to `max_result_size_bytes` (default **64 MiB**),
  and the server enforces a global `max_active_connections` cap (default
  **1000**, with a per-source-IP sub-cap default of 100). See
  `crates/server/shamir-server/src/boot/config.rs` (`max_result_size_bytes`
  default) and `:330-366` (`max_active_connections`/
  `max_active_connections_per_ip` defaults).
- **One reply is one frame.** Over TCP, WebSocket, QUIC and local sockets a
  reply is at most 16 MiB, whatever `max_result_size` and
  `max_result_size_bytes` allow; there is no reply in parts. A longer one is
  refused with `result_too_large`. Read less at once with `limit` or `select`,
  or use a cursor. A single row over 16 MiB can be read over these connections
  only without its long fields; over database REST a reply may be as long as the
  two settings allow. See [`LIMITS_REFERENCE.md`](LIMITS_REFERENCE.md).
- **`max_inflight_response_bytes` (RI-15's global in-flight response-byte
  budget) — the default is 256 MiB.** The global cap
  on the SUM of in-flight response bytes across every
  concurrently-executing batch/connection now defaults to
  `4 * max_result_size_bytes`'s own default (256 MiB), not unbounded — this
  matches the shipped `server.medium.example.ktav`/
  `server.small.example.ktav` profiles' own convention. `ByteBudget::acquire`
  (`crates/server/shamir-server-security/src/security/perimeter/byte_budget.rs`) makes a request wait for
  room, up to 30 s; a request that gets none is refused with `server_busy`
  before anything of it runs, and can be sent again. A reply holds its share
  until it is written to the client. One session never holds
  more than half of the cap at once (#2617), so a session that stops
  reading its replies cannot take the whole budget — the other half stays
  available to every other session. The boot refuses a configured cap below
  twice `max_result_size_bytes` — a smaller cap would let the first reply
  occupy the whole budget for its lifetime; the shipped profiles sit at 4×
  or more, and an explicit `null` (unbounded) stays accepted. With that
  headroom in place the share is never smaller than one max-size reply, so
  refusable growth past the share fails the batch for the budget, and a
  batch with any
  write keeps its whole reservation from the start, so once a write's
  effects are committed its reply's extra bytes are counted, not refused.
  A subscription acknowledgement whose encoded reply grows past the budget
  is refused `server_busy` like any other reply: its subscription
  reservations are removed and no grant is emitted, so the client never
  sees grants for subscriptions that no longer exist.
  A per-session
  share is not a per-user quota: one account spread over many sessions
  still holds a proportional part of the budget. A client that does not read is
  disconnected after 30 s plus the time its reply takes at 128 KiB/s, so
  several slow readers of very long replies can still make others wait. An
  operator who genuinely needs unbounded behavior can still opt back in by
  setting `security.query_limits.max_inflight_response_bytes: null`
  explicitly in their `.ktav` (an omitted key resolves to the finite
  default; an explicit `null` still resolves to `None`/unbounded — these are
  distinguishable because `#[serde(default = "...")]`'s default function
  only runs when the key is absent, not when it is present-but-null); the
  server logs a `tracing::warn!` at boot whenever it observes this resolved
  `None`, since it is now a deliberate escape hatch rather than an
  unexamined default. See `crates/server/shamir-server/src/boot/config.rs`'s
  `default_max_inflight_response_bytes` and
  `crates/server/shamir-server/src/engine/server/server_launcher`'s boot-time
  `ByteBudget::new` construction.
- **Cursors only support `Temporal::Latest` reads.** `AsOf`/`History`
  queries are rejected outright at `CreateCursor` with
  `cursor_temporal_not_supported`, not silently downgraded to `Latest`. See
  `crates/server/shamir-server/src/engine/db_handler/cursor_handlers`'s
  `create_cursor` and
  `crates/query/shamir-query-types/src/ops/batch/core/batch_error.rs`'s
  `BatchError::CursorTemporalNotSupported`.
- **A cursor gives all rows of its query.** A query with a `limit`, `offset`,
  `page` or `after` is refused at `CreateCursor` with `validation`, before
  anything is read. `page_size` is the size of a page; to stop earlier, close
  the cursor.
- **Cursors do not support `with_version: true`.** CR-B5: `CreateCursor`
  rejects `query.with_version == true` outright with
  `cursor_with_version_not_supported`, the same "reject, don't silently
  downgrade" discipline as the `Temporal::Latest`-only scope cut above — a
  cursor's every internal read runs at a pinned `Temporal::AsOf` snapshot,
  and that read path does not attach per-record versions, so honoring the
  flag would silently produce no versions instead of the real per-record
  stamps a plain (non-cursor) `with_version: true` read returns. See
  `crates/server/shamir-server/src/engine/db_handler/cursor_handlers`'s
  `create_cursor` and
  `crates/query/shamir-query-types/src/ops/batch/core/batch_error.rs`'s
  `BatchError::CursorWithVersionNotSupported`.
- **Which cursors page by key, and which by row count.** Paging by key needs an
  `ORDER BY` column whose values are all comparable. It is used only for a
  column that a schema rule declares `Int`, `Bool` or `String`, when the rule
  was bound while the table was empty and the column holds no null or missing
  value. Every other cursor pages by row count within its pinned version: no
  row is lost, but each page costs a scan. That includes columns without a
  schema, rules added to a table that already had rows, and `F64` (which may
  hold a stored `NaN`), `Dec`, `Big`, `Bin` and container columns.
- **An unreadable row does not fail a query.** A row whose stored bytes cannot
  be decoded is left out of `records` and named in `corrupt_records` as
  `{ table, id }`; the field is absent when there is none. Check it when a
  complete result matters.
- **`SELECT *` cannot be combined with other columns.** Computed fields are
  evaluated in every read plan, but `*` next to a named or computed column is
  refused, because it is not defined how the two would be merged. Name the
  columns instead.

- **The request budget counts bytes as sent, not as decoded.** A decoded
  request can take many times its size; one request is bounded by the value
  count (`LIMITS_REFERENCE.md`), the sum of concurrent ones below 64 KiB each
  or dense in values is not bounded by the 256 MiB.
- **The per-account share of the request budget is charged per connection's
  account.** The share (16 MiB) bounds what one
  account's sessions hold together, but it amounts to a de-facto per-user
  quota on large request bodies: an account with more than one oversized body
  in flight is refused with `server_busy` while a smaller account is not.
  The stream
  transports close the connection when the share or the budget refuses a
  body; HTTP answers 503 before the body is read. A reply's bytes are not
  share-bounded the same way: once a write's effects are committed, its
  reply's extra bytes are counted, not refused.

## 7. Numbers

- **A large integer literal in an operand position is a string.** A filter,
  `for_each` list, `$fn` argument, `$cond` branch, call parameter or schema
  `default` has no unsigned literal. Rust `lit_u64` sends the decimal string, and
  a write that takes it stores a string. TypeScript `litU64` sends it in a
  filter only and is refused in the other positions. Rows that earlier versions stored
  this way by `update` or upsert stay strings; see "Integers above `i64::MAX`"
  in [`guide/07-operations.md`](guide/07-operations.md).
- **A WASM guest reads an integer above `i64::MAX` as a string** (`shamir-sdk`
  `Value` has no unsigned variant), so writing it back stores a string. A
  `shamir` language procedure refuses such a value.
- **No decimal or set type in a record.** A schema rule of type `dec` or `set`
  is refused.
- **`u64` → `Big` promotion contract.** A `u64` value greater than
  `i64::MAX` promotes losslessly to `Value::Big`/`QueryValue::Big`
  instead of silently wrapping or clamping. `Eq`/`Gt`/`Gte`/`Lt`/`Lte`
  filters and `ORDER BY` correctly match/cross-compare a promoted `Big`
  value, including one stored as raw `uint64` wire bytes (fixed by FG-6 —
  `FilterNode::Compare` falls back to `materialize_at` + `compare_values`'s
  `Big`↔`Str` arm when `scalar_at` can't surface the value directly, and
  `ORDER BY`'s `QvSortKey` gained a numeric `Big` variant). See
  [`client-server-protocol-spec/NUMERIC_WIRE_SEMANTICS.md`](client-server-protocol-spec/NUMERIC_WIRE_SEMANTICS.md)
  for the full contract.
- **Plain `Int`↔`F64` comparison is now exact (CR-D3).** A cross-type
  comparison between a plain `Int` (`i64`, no `Big` involved) and an `F64`
  previously cast the `i64` to `f64` before comparing — since `f64`'s
  52-bit mantissa cannot represent every integer above `2^53`, this could
  silently collapse distinct large `i64` values (e.g. `i64::MAX` and
  `i64::MAX - 1`) onto the same `f64`, corrupting `Eq`/`Gt`/`Gte`/`Lt`/`Lte`
  filters and `ORDER BY` over columns like nanosecond timestamps or
  63-bit ids/hashes. Fixed in both `compare_values`
  (`crates/engine/shamir-engine-query/src/query/filter/evaluation/semantics/resolve.rs`) and `ORDER BY`'s
  `QvSortKey` ordering (`crates/engine/shamir-engine-query/src/query/read/projection/order.rs`) via
  an exact bounds-check + `floor`/`fract` technique — no `BigInt` needed:
  `f64`'s 11-bit exponent already covers every integer magnitude up to
  `2^63` exactly at the boundaries (`i64::MIN`/`i64::MAX` bound-check
  against exact `±2^63` `f64` literals), and any in-range `f64`'s
  `floor()` is losslessly castable to `i64`, so the residual tie only
  needs a `fract()` check. `Int`↔`Int` and `Int`↔`Dec` were already exact
  and remain unaffected; `Big`↔`F64` remains a deliberate, accepted
  approximation (see the FG-6/CR-C5 entry above) since `F64` is itself an
  inherently imprecise column type there.
- **`variance` and `stddev` refuse widely spread values.** They count in decimals of
  28 digits: when the squared deviations of all rows add up to more than about 7.9e28,
  the query ends with `out_of_range`. Timestamps in nanoseconds reach that when they lie
  a few days apart. Convert them to a larger unit in the aggregated expression.

## 8. `ttl_ms`

- **`ttl_ms` governs the in-memory read cache, not data expiration.**
  `MemBufferConfig::ttl_ms` controls how long an entry stays cached in RAM in
  front of the storage engine; the next read after that goes to the engine.
  Nothing is deleted: no write is held in the cache.

- **The buffer configuration needs a buffered repository.** `in_memory` and
  `hybrid` repositories have no buffer, nor have those recorded as
  `fjall_raw` (made by `CREATE REPO` in an earlier release, or loaded from a
  seed); they are not converted. `set`/`alter` of a table's buffer
  configuration there are refused (`buffer_config_no_effect`). Table buffer
  DDL only configures the read cache; no write is delayed.

- **The read cache ceiling counts entries, not the cache's own memory.** All
  read caches share one ceiling (`read_cache.max_bytes`, default 512 MiB),
  counted as key and value bytes with a floor of `max_bytes / max_entries` per
  entry; the bookkeeping of the cache is not counted. Under pressure idle
  caches are emptied first and busy ones give up a share, so a working set
  larger than the ceiling is read from disk again and again. The posting list
  caches of indexes and `hybrid` / `in_memory` data are not under it.

- **After an unclean stop the first `count(*)` of a table scans it.** The stored
  counter is written at a clean shutdown; otherwise it is not trusted, and
  writes to the table wait while it is counted once. The same holds for a
  directory written by an earlier release and for a restored online backup.
  Two concurrent `Snapshot` transactions that delete the same record can still
  leave the counter one short until the next count or `doctor --apply`.

- **A logical export carries only `ttl_ms` of the buffer configuration.** An
  import leaves `max_bytes` and `max_entries` at their defaults; set them
  again.

- **History retention is per node and needs a durable repository.** A
  replication follower (seeded or not) does not take the leader's
  `set_retention` policy. An `in_memory` repository loses it on restart, like
  its other table metadata. Releases that kept the policy in memory only wrote
  nothing to disk: set it again after upgrading.

## 9. Backup / Restore durability

- **Best-effort protection against power loss, not a guarantee.** `backup` and
  `restore` sync every copied file and the manifest, and a failure there fails
  the operation. The directory entries are synced as well, but a failure of
  that step is only logged: the affected entries may be lost if the power fails
  before the directory reaches the disk. On Windows directory entries are not
  synced at all. There is no strict mode; run the manifest check again after a
  suspected power loss. Survival of a power loss by `backup` and `restore` is
  not covered by an automatic test.

- **What the power-loss test checks, and what it does not.** A weekly Linux job
  (`power-loss.yml`, not a merge gate) runs the engine on a file system that
  drops everything not fsync'd (LazyFS), cuts it at chosen points and reopens:
  acknowledged `synced` writes are there, transactions are whole, indexes agree
  with a scan, and with the default durability what survives is a prefix of the
  writes. Not covered: a lost directory entry (the test file system keeps every
  created, renamed and removed name, so a forgotten directory fsync stays
  invisible), torn or reordered sectors, a drive that ignores flushes, the
  network server, `backup`, `restore` and replication, and Windows and macOS.

## 10. Repo engines

- **`hybrid` repo engine.** `CREATE REPO
  ... ENGINE 'hybrid'` is a working feature: table configuration
  (index/sorted-index/functional-index definitions, schema validators,
  the field-name interner) durably mirrors to disk while
  table data stays fully ephemeral in-memory (wiped on every restart).
  - **Requires the `fjall` cargo feature (same as the durable default).**
    The `Some("hybrid")` arm in `create_repo` and the `"hybrid"` arm in
    `factory_from_meta` are both gated by `#[cfg(feature = "fjall")]`.
    A build with `default-features = false` and `fjall` excluded cannot
    create a hybrid repo: `ENGINE 'hybrid'` falls into the
    unsupported-engine error path in that configuration, same as `fjall`
    itself would. See `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_db_repo.rs`
    (create-time arm, including the `data_root`-required guard) and
    `crates/engine/shamir-db/src/shamir_db/shamir_db/core.rs`
    (restart-reattach arm).

## 11. Scale and performance envelope

No comparative benchmarks have been published; the numbers below are internal
measurements (hosted-Linux CI runner, 2026-12-06, the `scale_envelope` bench,
each a single unrepeated run) and are not a promise.

The build measured is not the build shipped: the runs used the workspace
`bench` profile (`opt-level = 1`, no LTO), while the release binary is built
with `opt-level = 3` and fat LTO. The shipped binary has not been measured. The
bench also drives the embedded engine, without the server, the network or the
read cache.

- Loading through the production batch path (client chunks of 1,000 rows, one
  implicit transaction per chunk, file WAL with buffered commits, background
  drainer): 1,000,000 rows in 27 s (about 37,000 rows/s); 400,000 rows in 5.2 s.
  Load time grows linearly with the row count (fitted exponent 1.06 over
  50,000 to 400,000 rows). After the load at most about 1,000 entries remained
  undrained in memory at 400,000 and 1,000,000 rows, and the drain finished in
  42 ms at 1,000,000 rows.
- A full scan of 1,000,000 rows takes 0.66 s straight after the load, 0.61 s
  after the drain and 0.65 s after a restart (about 1.5 million rows/s); 0.32 s
  at 400,000 rows. Scan time grows linearly (fitted exponent 1.0 to 1.3 over
  50,000 to 400,000 rows). Restart (close, reopen, first read, row count
  equal) takes 0.75 s at 1,000,000 rows and 0.97 s at 400,000 rows for a table
  without secondary indexes.
- `CREATE INDEX` on an already loaded table: the regular (online) build takes
  21.0 s and the sorted build 20.6 s at 1,000,000 rows (9.3 s and 7.2 s at
  400,000 rows), growing linearly (exponent 1.1 to 1.2). The process
  resident-memory high-water mark was 0.8 GB (heap peak 0.41 GB) for the whole
  1,000,000-row run. The unique, FTS, functional and vector families were not
  re-measured at this size.
- The unique / sorted / FTS / functional / vector families block all writers
  for the whole backfill (§3): about 150 ms at 5,000 rows and 140 to 160 s at
  100,000 rows (`f78_writer_latency`, measured before the overlay fixes of
  2026-12-06 and not repeated). Only regular/hash builds online.
- The embedded table handle returned by `ShamirDb::get_table` writes rows
  directly: no WAL, no drainer. Such rows stay in the in-memory overlay until the
  table is flushed or reopened, so for bulk loads use the batch path above.
  Scans stay linear with a full overlay (143 ms for 80,000 such rows, fitted
  exponent 1.0); clearing a full overlay of 80,000 entries takes 71 ms.
- Measured earlier at 1,000,000 rows with the indexes created BEFORE the load
  (the `indexed` mode of the same bench, direct loader, one run on
  2026-12-06): the index is created on the empty table (about 10 ms), then the
  rows are loaded: 50 s with a regular index (20,100 rows/s), 65 s unique
  (15,500 rows/s), 51 s sorted (19,800 rows/s), 57 s FTS (17,500 rows/s), 48 s
  functional (20,700 rows/s), 359 s vector (dimension 64, 2,800 rows/s) and
  653 s with all six families together (1,530 rows/s). Process resident-memory
  high-water mark: 1.8 to 2.2 GiB for the scalar families, 4.0 GiB with the
  vector index, 4.5 GiB with all six. Restart (close, reopen, first read, row
  count equal, every index ready): 4.5 s regular, 4.8 s unique, 5.1 s sorted,
  2.2 s FTS, 4.4 s functional, 7.3 s vector, 8.8 s all six.
- A `ranked` full-text index reads every row on each table open (every
  restart) to count its documents and their lengths. A functional index is not
  rebuilt on open: its postings are on disk. Vector indexes restore from their
  snapshot.
- Cursor pages of ordered or grouped queries re-scan the pinned snapshot (§6).
- `ORDER BY` without a `LIMIT` and `DISTINCT` materialize the full matching set
  server-side; `GROUP BY` and aggregates hold one state per group.
- `$cond` / `$expr` are ~29×–190× slower than a flat comparison
  (`crates/engine/shamir-engine/benches/query_reads/filtering/cond_expr_eval.rs`).
- The `scale_envelope` bench (manual CI dispatch) measures up to 1,000,000 rows
  per table; the other benchmarks in the repository go up to 100,000 rows;
  larger tables have no published measurements
  (`docs/dev-artifacts/ops/CAPACITY_PLANNING.md`).

## Client coverage and shutdown limits

- **Client coverage.** Every handshake x transport cell the protocol admits is implemented in the Rust client, the napi binding and the TypeScript clients, except the cells that are physically impossible on a platform (for example TCP in a browser). The full table with per-cell status and the test that proves each cell is in the [client matrix](guide/client-matrix.md). Session over HTTP and mTLS are not part of the protocol.
- **Field-name dictionaries of the clients have no quota.** The Rust and TypeScript clients keep the field names a server sends for each repository and merge later deliveries into them. One delivery is bounded by the frame size, the total is not: it grows with the distinct field names of the repository, and a server the client has authenticated can make it grow without end. A client that must bound this memory closes the connection and drops the client object.
- **Shutdown is not a request-completion guarantee.** Shutdown bounds waits, not synchronous work: the connection-drain stage budget is `CONN_DRAIN_TIMEOUT` = 10 seconds (`crates/server/shamir-server/src/engine/server/server_handle/shutdown_owner.rs`), the outer shutdown deadline is 30 seconds (`crates/server/shamir-server/src/boot/runtime.rs`), and the login-worker drain budget is zero (`crates/server/shamir-server/src/engine/server/server_handle/shutdown_owner.rs`). These are not a guaranteed additive grace period; forced shutdown can interrupt work.
- **Fjall status is unverified.** Reviewed material provides no current evidence to classify a Fjall-specific flake as present or closed; reassess if current CI evidence is reported.

## 12. Security defaults

- **A concurrent `chown` reassignment to a just-dropped principal can leave
  stale ownership (task #2630).** `chown` resolves the target owner and then
  writes it into the catalogue without holding the ownership gate across
  check and write, so if the resolved principal is dropped in between, the
  catalogue keeps an owner that no longer exists. The orphan is not itself a
  drop blocker: the `drop user` owned-objects scan compares each record's
  owner to the principal being dropped, so records owned by a *different*
  deleted principal do not refuse anyone's drop. An administrator can repair
  the row by transferring it (`chown`) to a live principal. Sources:
  `crates/engine/shamir-db/src/shamir_db/execute/admin_meta/admin_access.rs`
  (`handle_chown`),
  `crates/engine/shamir-db/src/shamir_db/execute/admin_ddl/admin_users_roles.rs`
  (`owned_objects`),
  `crates/engine/shamir-db/src/shamir_db/shamir_db/access/meta.rs`
  (`ownership_gate`).
- A new database, repo, table, function, function folder or validator is
  private to its creator (`0o700`) until `chmod`-ed. The function namespace
  `fn://` is open (`0o777`) by default, as are folders that exist only as part of
  a function name and catalogue records stored without a mode
  (`crates/foundation/shamir-types/src/entries/access/resource_meta.rs`).
- Server-side source compilation (`compiler://`) is System-owned `0o700` by
  default: only a superuser can compile. A superuser grants it with
  `chmod` / `chown` / `chgrp` on `compiler://`. The grant covers only
  `lang = "shamir"`, compiled inside the server process. Rust source is not
  accepted any more — the server no longer runs a compiler for it; build the
  module yourself and upload a ready `.wasm`. A request with `source` must
  carry `lang: "shamir"`: a missing `lang` is refused with a message naming the
  accepted value, and `lang: "rust"` with a message pointing at the local build
  and the `wasm` upload. A grantee's function runs with the rights of whoever
  calls it, unless it is a `definer` function. A database that already stores a
  `compiler://` entry keeps it, including an old `0o755`, which now lets every
  authenticated user compile `shamir` source over the network — review it; the
  server never writes the default itself, so an entry exists only if somebody
  set it. Logical export and import carry it; a group on it is refused, like
  every group ACL.
- Functions and validators created earlier from Rust source keep their stored
  module and go on working after an upgrade — calls, describe, export, rename,
  backup and restore, logical dump are unchanged; only creating new ones from
  Rust source is gone.
- Over the network, other function and validator DDL needs a superuser,
  including inside an application schema migration: validators,
  uploading WASM bytes, `net_grants`, `secret_grants`, rename, `alter_function`,
  bind, unbind and drop are refused to everybody else with `permission_denied`,
  whatever `compiler://` or `fn://` grant. Drops need an HMAC tag and are refused
  inside a migration for everybody.
- Schema rules of a table are changed by its owner or a superuser; data `Write`
  is not enough. The one owner is the only grant: there is no group grant for
  schema rules. A `foreign_key` needs the referenced table's owner too. An interactive transaction (`TxExecute`) takes these operations,
  and the compile operations, from a superuser only.
- Functions and validators that a database manager created through a migration
  on an earlier version stay registered and keep running; review them.
- A stored function that returns a map can be called over the network only if
  every key is a registered field of the call's repo; otherwise the call is
  refused with `unknown_field_id`. This includes the `args` and positional
  keys of the parameters when a function echoes them
  (`crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs`,
  `query_value_to_dval`).
- The browser profile (`tls_no_export`) cannot bind a session to TLS: browsers
  offer no TLS exporter. The server identity is still verified against the pin;
  use a CA-verified certificate
  (`docs/guide-docs/client-server-protocol-spec/CLIENT_BROWSER.md` §4). The
  TypeScript client in Node refuses `rejectUnauthorized: false` on this profile
  for a non-loopback host.
- No at-rest encryption (`security/data-protection.md`); the audit log covers
  authentication events and a few administrative operations (such as
  `ALTER REPO`); most DDL and access changes are not in it.
- A stolen server identity key is replaced offline with `replace-server-key`
  ([compromise recovery](client-server-protocol-spec/IMPLEMENTATION_GUIDE.md#5-compromise-recovery--detailed-runbooks)).
  It has no overlap: every client, shell profile and follower needs the new pin.
  A planned change with an overlap window has no command. `audit_chain_key` is
  not replaced by any command (only a new data directory gets a new one), and a
  backup made before the replacement brings the old key back on restore.
- Keys in memory are not locked (`mlock` is not used); core dumps are disabled
  by the shipped systemd unit only.

## 13. WASM compilation tiers

- **The number of calls before an upgrade is not set per function.** DDL sets
  the mode of a function (`optimize`: `auto`, `now` or `never`); the threshold
  `hot_calls` and the number of background jobs belong to the engine
  (`WasmEngineOptions`) and have no DDL or configuration key.
- **Tier state is not persisted; every start recompiles on the fast tier.**
  The catalogue stores the `.wasm` bytes only; the compiled slot (engine,
  `InstancePre`, tier) lives in an in-memory `ArcSwap` and the call counter
  resets with the process, so after a restart every function is recreated on
  the fast (Winch) tier (on the optimized tier when its fast compile fails or the engine
  has no fast tier) and re-earns its upgrade after `hot_calls` calls.
  Sources: `crates/wasm/shamir-wasm-host/src/wasm/wasm_function`,
  `crates/wasm/shamir-wasm-host/src/wasm/engine/tier_upgrade.rs`.
- **Two-tier engines reserve pooling address space twice.** With tiering
  enabled and the pooling allocator active, both engines of the pair get
  their own pooling instance-allocation strategy (128 memory slots at the
  configured ceiling each), so the virtual-address-space reservation is paid
  twice; it is virtual address space, not resident memory. The pool-derived
  memory-limit rejection follows the optimized engine: the fast engine pools
  with the same ceiling or not at all. Sources:
  `crates/wasm/shamir-wasm-host/src/wasm/engine/wasm_engine.rs`.
