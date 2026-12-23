# Decision report — numeric field-ID wire, M1–M4

**Scope:** S.H.A.M.I.R. integration branch, fork draft PR #335 only.  
**Basis:** Read-only source review at `09f966738`, including the binding owner decisions, design documents, independent review reports, implementation and existing test assertions. No files changed; no builds, tests or benchmarks executed.

## Executive decisions

| Question | Decision | Implementation consequence |
|---|---|---|
| **M1** | **Option A, extended to operationally actionable errors.** | Append numeric fault codes; preserve existing numbers and meaningful aliases. Update all consumers together. |
| **M2** | **Keep 64 MiB and 1,000,000 names per repository. Require a process-wide dictionary budget before 0.1.0.** | Retain repository limits, introduce aggregate admission accounting and correct documentation. |
| **M3** | **Keep `DictionarySnapshot` as the guest ABI.** | No ABI reversal or compatibility decoder. Preserve sparse-merge semantics. |
| **M4** | **Confirm option A, the strict five-operation allowlist.** | Retain the security boundary; replace debug-string-based classification with typed classification. |

All four are engineering decisions within the delegated authority. None requires an `OWNER-ONLY` escalation.

---

## M1. Dedicated wire fault codes

**Decision:** Choose **option A**, with a precise extension: give dedicated codes to failures that require materially different client recovery actions, including operational state conflicts. Map other known failures onto existing semantically correct fault classes rather than indiscriminately mapping them to `InvalidRequest`. Do not transmit legacy string labels in a detail member.

**Reason:** The owner explicitly requires numeric OQL/DDL errors, including the napi boundary, and one wire representation (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:8–12,27–31`). The fault design explicitly forbids the former text-message member and requires preservation of transaction outcomes and retry semantics (`docs/dev-artifacts/design/field-id-wire.md:54`). The current bridge loses distinctions that the server already knows, notably `cursor_not_found`, which the TypeScript client explicitly requires (`crates/server/shamir-server/src/engine/db_handler/handler/core.rs:871–876`; `crates/client/shamir-client-ts/src/__tests__/data/e2e-cursors.test.ts:146,177`). A production database needs a stable machine-readable distinction between changing the request, refreshing state, retrying later, reopening a repository and escalating to an operator.

**Risk:** Expanding a closed enum breaks older decoders when they receive a new number, and overly specific errors can expose resource existence or accidentally encourage unsafe retries. Limit this through a coordinated flag-day update, authorization-before-disclosure, stable numeric assignments, explicit retry semantics and cross-language conformance tests.

### M1.1. New numeric assignments

The following is my allocation decision for this integration branch. These are **proposed assignments**, not a claim that they already exist.

| Number | Rust variant | Canonical client label | Required client action |
|---:|---|---|---|
| 38 | `UnknownDb` | `unknown_db` | Correct or refresh the database selection. |
| 39 | `UnknownRepo` | `unknown_repo` | Correct or refresh the repository selection. |
| 40 | `UnknownTable` | `unknown_table` | Refresh schema metadata or correct the table. |
| 41 | `CursorNotFound` | `cursor_not_found` | Discard the cursor handle; recreate the query if appropriate. |
| 42 | `NotFound` | `not_found` | Refresh the relevant admin object or operation handle. |
| 43 | `AlreadyExists` | `exists` | Inspect the existing object or use the supported idempotent form. |
| 44 | `StillReferenced` | `still_referenced` | Remove dependencies or explicitly request permitted cascading. |
| 45 | `OnlineExportNotFound` | `online_export_not_found` | Discard the stale export handle. |
| 46 | `OnlineExportUnavailable` | `online_export_unavailable` | Check server configuration, transport or feature availability. |
| 47 | `OnlineExportAlreadyRunning` | `online_export_already_running` | Inspect or wait for the existing job. |
| 48 | `OnlineExportScopeUnavailable` | `online_export_scope_unavailable` | Refresh the scope or retry later with bounded backoff. |
| 49 | `BackupAlreadyRunning` | `backup_already_running` | Inspect or wait for the existing backup. |
| 50 | `BackupUnavailable` | `backup_unavailable` | Check backup configuration or node capability. |
| 51 | `MigrationRestartRequired` | `migration_restart_required` | Restart migration through the supported recovery procedure. |
| 52 | `MigrationStateChanged` | `migration_state_changed` | Refresh migration state before deciding the next action. |
| 53 | `MigrationResidualLag` | `migration_residual_lag` | Retry migration commit after catch-up. |
| 54 | `ReplicationDestinationBound` | `replication_destination_bound` | Resolve the replication binding before lifecycle changes. |
| 55 | `ReplicationDestinationQuarantined` | `replication_destination_quarantined` | Perform the required quarantine recovery. |
| 56 | `PendingCreationBarrier` | `pending_creation_barrier` | Complete or remove the unfinished subscription creation. |
| 57 | `IndexDrainInProgress` | `index_drain_in_progress` | Wait for the index lifecycle transition before retrying. |
| 58 | `ServerShuttingDown` | `server_shutting_down` | Reconnect or select another available server; reconcile writes before replay. |
| 59 | `ResultTooLarge` | `result_too_large` | Reduce the result size, projection or page size. |

**Resulting closed set: `0..=59`, exactly 60 codes.** The first unknown number becomes 60.

I deliberately distinguish generic object absence from database, repository, table, cursor and export absence. These are different recovery domains, not merely different spellings of the same message.

`already_exists` is accepted as a legacy input alias for code 43; its canonical outward label is `exists`. Do not allocate a second number just for the synonym.

### M1.2. Complete disposition of the identified legacy families

The question's list is not exhaustive. The server error producers contain additional labels, and some labels mentioned as generic fallbacks already have a meaningful mapping.

#### Database and repository administration

| Legacy label | Decision |
|---|---|
| `unknown_db`, `unknown_repo`, `unknown_table` | New 38–40. |
| `table_not_found` | Alias 40 when it denotes an actual missing table, not a malformed reference. |
| `not_found` | New 42. |
| `exists`, `already_exists` | New 43. |
| `still_referenced` | New 44. |
| `persist_failed` | Existing `Internal` (10), unless the underlying error already supplies a more precise durability classification. |
| `cascade_drop_failed` | Existing `Internal` (10); do not imply that no work occurred. Require state reconciliation. |
| `unsupported_field` | Existing `UnsupportedOperation` (9). |
| `experimental_feature_disabled` | Existing `UnsupportedOperation` (9). |
| `unknown_repo_scope`, `batch_table_ref` | Existing `InvalidRequest` (0). A malformed scope table is not proof that a repository is absent. |
| `result_too_large` | New 59. |
| Untagged `query` or unrecognized legacy code | Retain the safe generic fallback; do not infer a new dedicated code from arbitrary prose. |

Evidence:

- `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_db_repo.rs:71–84,193–225,274–275,330–349,532–560`
- `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_replication.rs:383–385,563–576`
- `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:828–871`
- `crates/engine/shamir-engine/src/query/batch/runner/query_runner/helpers.rs:336–339`

The existing heuristic at `handler/core.rs:856–865` can infer `unknown_db` from an untagged “not found” message. **Do not make that heuristic authoritative for the new dedicated number.** Convert the relevant producers to structured classifications so that a missing repository cannot accidentally become a missing database.

#### Cursor, online export and backup

| Legacy label | Decision |
|---|---|
| `cursor_not_found` | New 41, distinct from `CursorExpired` (34). |
| `online_export_not_found` | New 45. |
| `online_export_unavailable` | New 46. |
| `online_export_already_running` | New 47. |
| `online_export_scope_unavailable` | New 48. |
| `export_scope_denied` | Existing `AccessDenied` (3). |
| `online_export_invalid_scope`, `online_export_invalid_form` | Existing `Validation` (6). |
| `online_export_unsupported`, `online_export_not_configured` | Existing `UnsupportedOperation` (9). |
| `backup_already_running` | New 49. |
| `backup_unavailable` | New 50. |
| `backup_invalid_destination` | Existing `Validation` (6). |
| `backup_io_error` | Existing `Internal` (10). |
| `server_shutting_down` | New 58. |

Evidence:

- `crates/server/shamir-server/src/engine/db_handler/cursor_handlers/fetch.rs:308`
- `crates/server/shamir-server/src/engine/db_handler/repo_admin/execute.rs:789–799,822–837,934–968`
- `crates/server/shamir-server/src/engine/db_handler/repo_admin/support/export_gate.rs:176–186`
- `crates/engine/shamir-db/src/shamir_db/gateway/online_backup.rs:46–52`

`online_export_unavailable` and `online_export_scope_unavailable` are intentionally different. The former includes a disabled service or unavailable transport capability; the latter explicitly denotes a temporarily unavailable scope. Treating both as an automatically retryable failure would be incorrect.

Likewise, a backup destination rejected by validation does not require another protocol number. The operation itself supplies the context, and no filesystem path or sensitive destination detail should be returned.

#### Migration

The complete literal **non-schema `migration_*` family** found in the production migration handler is:

| Legacy label | Decision |
|---|---|
| `migration_start_error` | Existing `Internal` (10), only when there is no more precise underlying code. |
| `migration_cutover_error` | Existing `Internal` (10), subject to the same rule. |
| `migration_restart_required` | New 51. |
| `migration_state_changed` | New 52. |
| `migration_residual_lag` | New 53. |

The distinction is directly justified by `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_migration.rs:238,322,400–446,657`: an absent source freeze requires a restart, changed identity requires a state refresh, and residual lag explicitly instructs the caller to retry `CommitMigration`. Those are three incompatible recovery actions.

**Correction to the premise:** The following schema migration labels are **already classified** by the server as `MigrationFrozen` (22), not `InvalidRequest`:

- `table_migrating`
- `schema_migration_in_progress`
- `schema_migration_in_doubt`
- `schema_migration_checksum_mismatch`
- `schema_migration_gap`
- `schema_migration_predecessor_mismatch`
- `schema_migration_follower_read_only`
- `schema_migration_durability_unavailable`
- `schema_migration_postcondition_failed`
- `schema_migration_identity_mismatch`

Source: `crates/server/shamir-server/src/engine/db_handler/repo_admin/support/wire_faults.rs:75–88`.

**Keep that established mapping in this lane.** Do not renumber 22 or conflate the migration coordinator's three distinct recovery instructions with the existing schema migration refusal family. Code 22 must not be advertised as unconditionally retryable.

#### Replication and related storage errors

Reading the engine error producers also reveals classifications that should not become indistinguishable from malformed input.

| Legacy label | Decision |
|---|---|
| `replication_destination_bound` | New 54. |
| `replication_destination_quarantined` | New 55. |
| `pending_creation_barrier` | New 56. |
| `index_drain_in_progress` | New 57. |
| `binding_destination_mismatch` | Existing `Validation` (6). |
| `ephemeral_backend_requires_completed_reseed` | Existing `ResyncRequired` (32). |
| `reopen_required`, `repo_requires_reopen` | Existing `WalRequiresReopen` (17) when expressing the same repository reopen requirement. |
| `subscription_catalogue_invalid` | Existing `Internal` (10). |
| `atomic_batch_unsupported` | Existing `UnsupportedOperation` (9). |
| `resync_required` | Existing 32, unchanged. |

Evidence:

- `crates/storage/shamir-storage/src/core/error.rs:309–336`
- `crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs:216–225`
- `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_replication.rs:125,253,574–580,665,724–729`

The separately defined replication seed classifications should retain their own internal vocabulary, without one new public number per seed validation failure. For any that reach this bridge, use these explicit folds:

- `seed_incomplete_install`, `seed_source_regression` → `ResyncRequired` (32).
- `seed_ordinary_repository`, `seed_wrong_scope`, `seed_wrong_publication`, `seed_missing_identity`, `seed_wrong_identity`, `seed_wrong_history_epoch`, `seed_wrong_schema`, `seed_horizon_above_bookmark`, `seed_bookmark_overflow` → `Validation` (6).
- `seed_competing_owner`, `seed_conflicting_binding` → `ConflictingBinding` (11).
- `seed_upstream_unavailable` → `Internal` (10), without promising automatic replay.

Source: `crates/engine/shamir-db/src/shamir_db/execute/replication_seed/error.rs:28–45`.

Preserve already structured underlying codes instead of replacing them with wrapper fallbacks. The point is to improve the public contract, not erase information the storage engine has already classified.

### M1.3. Is adding numbers safe?

**Yes, as a coordinated change to this unreleased numeric candidate. No, as an uncoordinated rolling upgrade between existing closed-list implementations.**

The distinction matters:

| Compatibility concern | Finding and decision |
|---|---|
| Existing numbers | The Rust enum explicitly assigns 0–37. Never change, reorder or reuse those assignments. |
| New numbers | Append 38–59. I found no separate reserved fault-code range occupying those numbers. |
| Unknown numbers | Continue rejecting them. Move the first-unknown negative test from 38 to 60. |
| Fault member namespace | Member 1 remains forbidden. Do not introduce a string detail member. |
| Other numeric namespaces | Reply-type reservations, operation tags, grammar member IDs and guest error kinds are separate namespaces. Do not alter them. |
| Mixed versions | Old decoders refuse the new numbers. Ship the producers and consumers together under the candidate's existing flag-day approach. |

Evidence:

- `crates/query/shamir-query-types/src/wire/scalars/wire_fault.rs:10–51,95,156,197–198`
- `crates/query/shamir-query-types/src/wire/scalars/tests/wire_fault_tests.rs:42,181–182`
- `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs:46–50`
- `docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:65–71`

The current test explicitly rejects 38 because it is **unregistered today**. That is not a permanent reservation of number 38.

The owner has already chosen one flag day rather than gradually introducing a second named protocol. This is the correct time to extend the list. After external release, the same change would require an explicit compatibility/versioning decision.

### M1.4. Mandatory implementation coverage

The implementation lane must update all of these together:

| Component | Required change |
|---|---|
| Rust wire enum | Append variants and update `from_number`, canonical labels, strict deserialization and diagnostics. `crates/query/shamir-query-types/src/wire/scalars/wire_fault.rs:13–198` |
| Server bridge | Update forward mapping, aliases and the inverse test-only mapping. `crates/server/shamir-server/src/engine/db_handler/repo_admin/support/wire_faults.rs:18–155` |
| Server producers | Preserve structured error codes; remove reliance on message guessing for newly dedicated classifications. `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:850–876` |
| Transaction reasons | Append the same numeric discriminants and maintain both exhaustive conversions. `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs:46–106,145–189` |
| Engine abort classification | Align plan-stage classifications, including typed `CursorNotFound`, currently folded into `Validation`. `crates/engine/shamir-engine/src/query/batch/runner/query_runner/helpers.rs:277–289,299–359` |
| Rust client | Update exhaustive rendering and error classification. `crates/client/shamir-client/src/error.rs:168` |
| TypeScript | Update shared labels, presentation and cross-language checks. `crates/client/shamir-client-ts/src/core/support/wire-dict/primitives/fault-codes.ts:2–28`; `crates/client/shamir-client-ts/src/core/support/errors.ts:61` |
| Node | Update both the native Rust mapping and JavaScript number-to-label table. `crates/client/shamir-client-node/src/lib.rs:241`; `crates/client/shamir-client-node/js/wrapper.js:109` |
| Guest fault table | Extend `ALL_CODES`; retain guest error kind 1 for every database fault and leave kinds 2/3 unchanged. `crates/query/shamir-query-builder/src/write/dict/fault_table.rs:1–9,40–45` |
| Wire ledger | Synchronize the registered enum with the Rust source and validate the resulting snapshot. |
| Tests and documentation | Update all closed-set counts, maximum-code assertions, unknown-code refusals, numeric vectors and the protocol reference. |

**Important existing drift:** `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:18347–18561` currently ends its `WireFaultCode` variant list at `AsOfVisibilityTimeout` (33). The Rust source already contains the four additional cursor codes 34–37.

The ledger update must therefore include **34–59**, not merely 38–59. Preserve the ledger's append-only order. The ledger is not evidence that codes 34–37 are available for reuse.

The minimum CI acceptance criteria are:

1. Round-trip every number 0–59 in Rust and TypeScript.
2. Reject 60 and other unregistered numbers, malformed members and forbidden text member 1.
3. Verify the canonical number/label correspondence in Rust, TS, Node and the guest table.
4. Verify `TransactionAbortReason::as_u64()`, `from_number()` and `code()` round-trip to exactly the same number.
5. Preserve the existing cursor e2e assertions unchanged.
6. Exercise server authorization behavior so that denied access does not become a new existence oracle.
7. Verify that `migration_residual_lag`, `migration_state_changed` and `migration_restart_required` remain distinguishable without text parsing.

**Do not weaken tests to accept `invalid_request` in place of `cursor_not_found`.** That would conceal the contract regression rather than resolve it.

---

## M2. Repository dictionary quota

**Decision:** Keep **both** current hard repository limits: **64 MiB of cumulative UTF-8 name bytes and 1,000,000 distinct names**. Keep the smaller request-level limits unchanged. Require a finite, configurable **process-wide dictionary budget before 0.1.0**, covering all resident repository dictionaries.

**Reason:** The 64 MiB value matches the documented tunable default, while 60 KiB is appropriately a registration-request limit, not a useful lifetime repository limit (`crates/foundation/shamir-tunables/src/lib.rs:180–184`; `crates/foundation/shamir-types/src/core/interner/quota.rs:3–6`). The interner separately allocates a forward key and a reverse `Arc<str>`, so logical name bytes are not a bound on real memory, and the count limit independently controls per-entry overhead (`crates/foundation/shamir-types/src/core/interner/interner.rs:321–360`). The owner made registration a normal SDK operation and dictionary access available to repository principals, making aggregate resource admission part of the database's normal production security and availability model (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:69–71,80–83`). A per-repository limit alone cannot bound the resource consumption of a multi-repository process.

**Risk:** A global budget can cause one repository to affect another, reject legitimate schema growth, or interfere with opening existing databases after a limit reduction. Limit this with independent per-repository caps, atomic aggregate reservations, explicit recovery behavior, startup configuration, observability and tests for concurrent admission and reclamation.

### M2.1. Fixed limits

| Limit | Decision |
|---|---:|
| Maximum registered name length | 256 UTF-8 bytes |
| Maximum unique names per registration request | 256 |
| Maximum aggregate name bytes per request | 60 KiB |
| Maximum distinct names per repository | 1,000,000 |
| Maximum aggregate name bytes per repository | 64 MiB |
| Lower operator-configured repository limits | Supported |
| Higher operator-configured repository limits | Cannot exceed the safety ceilings |

The request limits are separately implemented in:

- `crates/engine/shamir-db/src/shamir_db/execute/admin_meta/admin_interner.rs:20,153–155`
- `crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/guest_insert.rs:8,24–39`
- `docs/dev-artifacts/design/field-id-dictionary-delivery.md:127–135`

Restoring 60 KiB as the repository-wide limit would conflate two different resource boundaries. It would also create a surprisingly small permanent dictionary for a database that now requires field-ID registration for normal queries and schema operations.

**Correction to the tunable premise:** The byte tunable is still technically clamped by `with_labeled_quota`, but its 64 MiB default is no longer reduced to 60 KiB. Values above 64 MiB remain clamped intentionally (`crates/foundation/shamir-types/src/core/interner/interner.rs:227–241`).

The name tunable has an additional documentation inconsistency: its nominal default is 1,048,576, while the effective hard ceiling is 1,000,000. `docs/guide-docs/LIMITS_REFERENCE.md:27` describes the former.

**Decision for that inconsistency:** Align the tunable default and documentation to the effective **1,000,000** limit. This does not reduce the present effective capacity.

### M2.2. Process-wide budget

The following is a concrete starting policy so that the implementation lane does not have to wait for a sizing decision.

| Setting | Initial default |
|---|---:|
| `SHAMIR_INTERNER_PROCESS_MAX_NAMES` | 4,000,000 |
| `SHAMIR_INTERNER_PROCESS_MAX_NAME_BYTES` | 256 MiB |
| Enforcement | Both limits must admit a new registration. |
| Configuration | Positive startup values, with smaller limits supported for constrained deployments. |
| Failure | Existing numeric `InternerQuotaExceeded` (4). |

These are **new proposed settings**. They are not present in the reviewed source.

The default permits approximately four simultaneously full-sized repository dictionaries, or a larger number of partially filled dictionaries. Using the question's supplied estimate of 150–250 MiB per full repository, four full dictionaries imply approximately **600 MiB–1,000 MiB** of resident memory before temporary snapshot and serialization overhead.

That is a planning estimate, not a measured bound. I did not run memory benchmarks. The dual aggregate limits are intended to bound dictionary growth; they are not a guarantee that the entire database process fits in 1 GiB.

For smaller deployments, administrators must be able to lower both process settings. The default must not be unlimited.

### M2.3. Required accounting semantics

1. **Account at the interner admission boundary.** Do not implement a server-only request counter. Embedded access, admin touch, guest registration and other publication paths must share the applicable accounting.
2. **Reserve before allocation and publication.** Use atomic counters with checked addition and rollback, consistent with the existing `QuotaCounters::reserve` pattern in `crates/foundation/shamir-types/src/core/interner/quota.rs:83–99,108–126`.
3. **Charge only newly published names.** Existing-name lookups should continue to succeed at capacity. Duplicate registration races must refund redundant reservations.
4. **Account for existing dictionaries.** Loading persisted state, restoring state and explicit-ID publication must not invisibly escape aggregate accounting. Existing unmetered paths require a deliberate distinction between trusted recovery and ordinary user-driven growth.
5. **Release accounting on actual dictionary retirement.** A logical drop must not prematurely refund memory still owned by live interner instances. Renaming an existing repository must not charge it twice.
6. **Never truncate an existing dictionary to fit a budget.** Never recycle published IDs or alter incarnation semantics as a quota response.
7. **Fail safely on insufficient recovery capacity.** Preserve durable data, provide an actionable local diagnostic and allow an operator to increase the configured budget. Do not silently open a partially reconstructed dictionary.
8. **Expose aggregate usage and rejection telemetry.** At minimum, resident names, logical bytes, configured limits and rejection counts. Keep telemetry low cardinality; do not expose field spellings.
9. **Keep the normal lookup path free of global locks.** Aggregate accounting belongs on first publication and lifecycle transitions, not every field lookup.

The current distinction between metered and unmetered insertion is visible at `crates/foundation/shamir-types/src/core/interner/interner.rs:296,321–339,767`. The existing implementation also constructs state before attaching the effective quota at lines 232–241, which is why merely adding another registration precheck is insufficient.

### M2.4. Separate issue: dictionary delivery capacity

A 64 MiB dictionary is not necessarily a 64 MiB MessagePack response. Pair headers, IDs, string headers and intermediate allocations add overhead.

The design already states that a snapshot exceeding the transport budget must not be truncated and advertised as complete (`docs/dev-artifacts/design/field-id-dictionary-delivery.md:76–89`). The current dump producer collects dictionary entries into the receipt at `crates/engine/shamir-db/src/shamir_db/execute/admin_meta/admin_interner.rs:89–105`.

**Release acceptance requirement:** Demonstrate that every dictionary permitted by the effective registration policy can be bootstrapped or refreshed within the supported transport and guest limits, using bounded delivery where necessary. A large valid dictionary must not permanently strand a cold client.

This is an independent delivery requirement, not a reason to restore the 60 KiB repository ceiling.

### M2.5. Release status

The process-wide ceiling is a **before-0.1.0 requirement**, not a request for immediate rollback of the current repository quota change.

The implementation can proceed in its own lane while the other numeric-wire work continues. The finite aggregate bound and its recovery semantics should be a release gate because the cost of unrestricted growth is exhaustion of the shared database process, not simply poor performance for the offending repository.

---

## M3. `db_touch_fields` guest ABI

**Decision:** Keep the **`DictionarySnapshot` payload** as the sole successful `db_touch_fields` reply contract. Do not restore the bare IDs-array form and do not introduce a dual decoder.

**Reason:** The current design already specifies the snapshot, including request-ordered pairs, and the actual gateway emits that exact payload after the registration persistence step (`docs/dev-artifacts/design/field-id-wasm-guest.md:135`; `crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/facade.rs:400–468`). The SDK checks incarnation, watermark regression, cardinality, spelling order and nonzero IDs before committing a sparse merge (`crates/wasm/shamir-sdk/src/api/dictionary.rs:48–93`). The independent numeric merge review documents why an incarnation check must protect the actual merge rather than merely the initiation of a request (`docs/dev-artifacts/reports/review-numeric-merges.md:36–53`). A bare array cannot carry the same identity and freshness evidence without adding another protocol mechanism.

**Risk:** The snapshot is larger than a bare ID list and can be misinterpreted as a complete dictionary, allowing a client to skip entries that were registered concurrently. Limit this through bounded registration requests, strict decoding, atomic validation-and-merge and the rule that a sparse touch does not advance a complete-cache watermark across missing entries.

### M3.1. Frozen contract

| Property | Decision |
|---|---|
| Import | `db_touch_fields` |
| Import signature | `(names_ptr, names_len, out_ptr, out_cap) -> i64` |
| Request | MessagePack array of UTF-8 field names. |
| Deduplication | First occurrence wins; preserve first-seen order. |
| Successful reply | Numeric `DictionarySnapshot` payload `{1: Inc, 2: W, 3: [[id, name], …]}`. |
| Incarnation | The live repository dictionary incarnation. |
| Watermark | The repository's published watermark at the response boundary. |
| Pairs | Exactly the distinct requested spellings, in request order, including already registered names. |
| Authorization | Repository Write permission is mandatory. |
| Persistence | Persistence must succeed before reporting successful registration. |
| Failure | Existing typed fault reply; no success-shaped partial response. |
| Compatibility | No legacy bare-array decoder and no additional import. |

The implementation evidence is end-to-end:

- Gateway registration and snapshot construction: `crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/facade.rs:400–468`.
- Host binding: `crates/wasm/shamir-wasm-host/src/wasm/bindings/db.rs:622–653`.
- SDK import signature: `crates/wasm/shamir-sdk/src/runtime/host_imports.rs:121–122,173–179`.
- SDK decoder and merge: `crates/wasm/shamir-sdk/src/api/dictionary.rs:48–93,178–179`.
- Host-side lowering: `crates/wasm/shamir-wasm-host/src/runtime/context/wire_lower.rs:100–120`.

The current design document is already corrected. **No design reversal is required.**

### M3.2. The essential semantic rule: sparse does not mean complete

The snapshot is the **payload format**, not a claim that the returned entries cover every ID up to `W`.

For example:

- The guest's complete dictionary watermark is 100.
- Other callers publish IDs 101–109.
- The guest registers a requested name and receives ID 110, with watermark 110.

The guest may install the returned binding at 110. It may **not** claim that its complete local dictionary now covers IDs 101–110.

Its next refresh must still recover the missing interval. The existing host lowering explicitly describes this as “sparse merge, no watermark change” at `crates/wasm/shamir-wasm-host/src/runtime/context/wire_lower.rs:100`.

The reported watermark remains useful: it establishes freshness constraints and detects regressions. It is not permission to invent completeness.

### M3.3. Required conformance coverage

The ABI lane should retain or add coverage for:

- Duplicate request names and first-seen order.
- Existing and newly minted names in one reply.
- Wrong incarnation.
- Regressed watermark.
- Zero ID, duplicate/conflicting pair, wrong order and missing pair.
- A sparse reply above a watermark gap followed by a complete refresh.
- Write denial, quota exhaustion and persistence failure.
- No data-bearing database request after a failed touch or unresolved second miss.
- Rejection of the old IDs-array reply.

One additional implementation detail should be tracked: the current host dictionary fault conversion maps permission failures to 3 and other gateway failures to 10 (`crates/wasm/shamir-wasm-host/src/wasm/bindings/db.rs:536–543`). Where the gateway can preserve a structured quota refusal, the host should propagate code 4 rather than lose it as `Internal`. This is error-classification work, **not** an ABI shape change.

---

## M4. Guest gateway operation allowlist

**Decision:** Confirm **option A**, the explicit, default-deny gateway allowlist. Permit exactly `Read`, `Insert`, `Update`, `Set` and `Delete` within a flat batch. Retain refusal of every other operation, including `Batch`, `ForEach`, `Call`, subscription operations and all administrative operations. Keep the policy independent of the invoking actor's privileges.

**Reason:** The gateway design demonstrates that `authorize_batch` does not provide a complete guest capability boundary: many administrative operations rely on operation-specific or server-only authorization, and the backup family was the concrete example identified in the review (`docs/dev-artifacts/design/guest-gateway-op-allowlist.md:89–103,138–147`). Both numeric guest requests and lowered requests converge on the same gateway execution method, so enforcing the policy there protects both paths (`crates/wasm/shamir-wasm-host/src/wasm/bindings/db.rs:225–260`). The actual facade now checks admission before reconstructing scopes and calling `execute_as` (`crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/facade.rs:843–879`). A database procedure's authority should be the intersection of the guest capability surface and the effective actor's permissions, not every capability available to its caller.

**Risk:** Existing handwritten guests that relied on administrative or nested operations will be refused, and an incorrectly implemented classifier could admit a new operation or impose excessive work on every guest request. Limit this with explicit typed classification, exhaustive operation coverage, a fixed refusal code, pre-dispatch rejection and a separate reviewed decision for any future capability expansion.

### M4.1. Exact admission policy

| Operation family | Decision |
|---|---|
| `Read` | Allow, subject to ordinary table ACLs and scope validation. |
| `Insert` | Allow, including all existing additional access checks. |
| `Update` | Allow. |
| `Set` | Allow. |
| `Delete` | Allow. |
| Flat request containing multiple allowed operations | Allow. |
| `Batch`, `ForEach` containers | Deny, even when all children are data operations. |
| `Call` | Deny. |
| `Subscribe`, `Unsubscribe` | Deny. |
| Database, repository, table, index, schema and migration administration | Deny. |
| User, role, ACL, function and security administration | Deny. |
| Replication, backup, export, cancellation and server management | Deny. |
| Dictionary administration through general `db_execute` | Deny; use the dedicated dictionary imports. |
| Newly introduced `BatchOp` variants | Deny unless explicitly reviewed and admitted. |

This is the policy already expressed by `GUEST_ALLOWED_OPS` at `crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/facade.rs:30–35`.

It matches the design recommendation at `docs/dev-artifacts/design/guest-gateway-op-allowlist.md:224–252`.

**`Set` stays allowed.** Although the current language does not expose a dedicated upsert builtin, it is already a data operation with the corresponding scope binding and access checks. There is no security benefit in making it an inconsistent exception among the five data operations.

**Containers stay denied.** A flat `BatchRequest` remains valid; a `BatchOp::Batch` nested inside it does not. These are different concepts and the implementation documentation should keep that distinction explicit.

### M4.2. Required hardening of the current implementation

I confirm the **policy**, but I do not approve the current classification mechanism as the final production implementation.

At `crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/facade.rs:655–670`, the admission walk currently:

1. Formats each entire operation using its derived `Debug` representation.
2. Extracts the first part of the resulting string.
3. Tests that string against the allowed kind names.

That is an unsuitable foundation for a production security boundary.

It binds authorization behavior to a diagnostic formatting convention and may allocate and format an entire operation payload simply to identify its variant. This is especially unnecessary for large inserts and nested requests.

**Implementation decision:** Replace the debug-string classifier with typed `BatchOp` variant matching.

Requirements:

- Classify the operation by its Rust variant, not its textual or serialized representation.
- Preserve the full-tree admission boundary.
- Retain the existing `gateway_op_disallowed` refusal through the existing error mechanism.
- Generate any diagnostic operation-kind name from static metadata, not the formatted payload.
- Make new variants require an explicit classification review through exhaustive compile-time or exhaustive classification-test coverage.
- Do not add another public gateway API merely to implement this policy.
- Keep admission before scope construction, engine execution and any data-operation side effect.

The existing tests already provide a useful foundation: `crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway/facade/tests/db_gateway_request_tests.rs:436–475,503–508` pins the coded refusal and begins the typed surface classification.

The design reviewed 93 variants. The invariant to preserve is **five explicitly admitted data variants**, not the incidental historical total of 93. Future variants must not silently widen the guest surface.

### M4.3. Why not extend `authorize_batch` instead?

| Approach | Assessment |
|---|---|
| **A. Explicit gateway allowlist** | Correct capability boundary; small auditable surface; independent of the actor's administrative privilege. |
| B. Extend general batch authorization | Valuable as defense in depth where separately justified, but insufficient as the guest policy. |
| C. Maintain a denylist of dangerous operations | Rejected. Newly introduced operations would be admitted by default. |
| D. Rely on the guest language/compiler or SDK | Rejected. The host accepts guest-provided request bytes independently of what the language can construct. |

The difference is fundamental:

- **Authorization** answers whether a principal may perform an operation.
- **Capability restriction** answers whether a stored function is permitted to request that operation at all.

An administrator or setuid function owner can legitimately have broad administrative permissions without those permissions becoming part of the guest execution ABI.

The gateway should therefore continue applying its narrow operation policy first, rebuilding trusted repository scopes, and then applying ordinary effective-actor authorization through `execute_as`.

### M4.4. Acceptance criteria

The existing policy should remain a release-blocking security invariant:

1. Every admitted variant succeeds when the actor has the necessary permissions and fails when those permissions are absent.
2. Every non-admitted variant receives `gateway_op_disallowed`, including when the effective actor is privileged.
3. A mixed allowed/disallowed request is refused as a whole before any allowed data operation executes.
4. Nested containers are refused, not silently flattened or skipped.
5. Numeric and host-lowered request paths enforce the same operation restriction.
6. Guest-supplied scope entries cannot override the gateway's reconstructed repository incarnations.
7. The classification mechanism does not format request data or expose operation payloads in its refusal.
8. Adding a `BatchOp` variant cannot silently admit it to guest execution.

---

## Implementation handoff

| Lane | Work authorized | Priority |
|---|---|---|
| M1 — fault namespace | Append codes 38–59, complete semantic mappings, synchronize abort reasons, clients, guest table, ledger and tests. | Integration blocker |
| M2 — interner budget | Retain existing repository limits; implement aggregate process admission, recovery accounting and documentation corrections. | Before 0.1.0 |
| M3 — guest dictionary ABI | Freeze the existing snapshot contract; close any sparse-merge and refusal-conformance gaps. | No ABI rewrite |
| M4 — gateway policy | Preserve strict five-operation admission; replace diagnostic-string classification with typed classification. | Security release blocker |

All four lanes may start without another owner decision. The M1 and M3 lanes should coordinate ownership of guest fault translation; M2 and M3 should coordinate quota error propagation. Neither dependency requires a change to the agreed ABI.

## Decisions against the stated recommendations

- **M1 — partial departure from the narrow reading of option A.** I recommend additional operational codes beyond simple not-found, exists and dependency failures because restart, refresh, wait, reseed and reconnect are materially different recovery actions. I reject both a number for every internal label and a textual detail escape hatch.
- **M2 — no explicit recommendation was stated.** I retain both current repository caps but make aggregate process protection mandatory before 0.1.0 rather than treating repository-local quotas as sufficient.
- **M3 — no departure.** The corrected snapshot design stays.
- **M4 — no departure from option A.** The only required implementation change is to harden how the approved policy is enforced, not to widen or replace it.
