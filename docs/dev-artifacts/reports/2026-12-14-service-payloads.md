# 478/A3 — Service payload register (engine-generated admin results), 2026-12-14

**Evidence boundary.** Every row below is read from source on this worktree
(`numeric-a3-payloads-2210`, base `4c11af7de`). No build, test, benchmark or CI
run was performed in this lane; the oracles named at the end are executed by the
PR's CI. `OBSERVED` = a call site, type or reader quoted by file:line.
`INFERRED` = a consequence or recommendation.

**Lane scope.** `DB/execute` (all `admin_result*` call sites and every other
engine-generated map result), the engine batch runner and its result-size
accounting, `Q/read/receipts`, the related `Q/admin/types` files and
`Q/read/core/query_record.rs`. The dictionary registry (`TW/ids`,
`P/wire-dictionary.json`, `DIC/*`) belongs to A1: **this lane allocates no id**.
Section 4 is the allocation request A1/integrator must process.

## 1. The grammar these rows are judged against

`OBSERVED`. One batch response is `results: {alias → QueryResult}`; each
`QueryResult.records` entry is one of (`Q/read/core/query_record.rs:27–36`):

| Record | Meaning | Wire form |
|---|---|---|
| `Direct(QueryValue)` | the generic row/data map | string-keyed map **in both modes** |
| `Inserted(InsertedRecord)` | a write result row | fields (+ `_id`) |
| `IdBytes(ByteBuf)` | id-keyed rows under `result_encoding = Id` | opaque bin |
| `TypedReply(TypedReplyDto)` | a pinned protocol payload | `{id: payload}` in wire mode, payload only otherwise (`:55–60`) |

The typed-reply registry is ids **0–2** (export start/status/cancel), **4**
changes-since, **5** apply, **6** plan, **7** status of application-schema
migrations, **8** live replication status; id **3** is the reserved seed-status
shape and is **refused on every path** (`Q/read/receipts/typed_reply_id.rs:1–26`,
`typed_reply_id_decode.rs:114–126`, `typed_reply_dto_decode.rs:59–61`).

Two consequences drive this lane:

1. A `Direct` record is **always** string-keyed — even on the numeric wire. So
   every service-owned wrapper key (`subscriptions`, `created_table`, …) that
   travels in a `Direct` record is still a named protocol key. Only a
   `TypedReply` can carry a service-owned payload on the numeric wire.
2. `QueryValue` maps are `TMap<String, QueryValue>`
   (`crates/foundation/shamir-types/src/types/value.rs:29`). The numeric
   envelope's key is an unsigned integer, so a typed reply **cannot** be
   expressed inside any `QueryValue` tree (section 6).

Local engine markers (`$param`/`$query`/`$ref`/`$fn`/`$expr`/`$cond`) are
resolved by the runner before a record is produced
(`crates/engine/shamir-engine/src/query/batch/runner/param_subst.rs:1–40`), so
no marker reaches a record on either path; the oracle in section 7 pins that for
a nested and a Tx result.

## 2. The register

`results[alias]` is the only slot: the carrier is a property of the **producing
op**, and `admin_result` (`DB/execute/core/helpers.rs:24–43`) and
`admin_result_with_op_id` (`:55–86`) both wrap a `QueryValue` into exactly one
`Direct` record. 93 textual call sites in 16 non-test files under
`DB/execute` (excluding `helpers.rs`) land in the families below; a family is
"service-owned" when its record's top-level keys are protocol field names rather
than user data.

| # | Family (producer call sites) | Slot payload (service-owned keys) | Carrier today | Readers (Rust / TS + shell) | Proposal |
|---|---|---|---|---|---|
| 1 | DB lifecycle — `CreateDb`/`DropDb`/`RenameDb` (`admin_db/admin_db_repo.rs:65,86,128,241,661`) | `created`/`dropped`/`existed`/`db`/`renamed_db`/`to` | `Direct` | `BatchResponse.results[alias].records` (public `execute`); TS/napi `.rows()` generic record adapter; shell admin printers | keep `Direct`, no slot (row data the SDK renames) |
| 2 | Repo lifecycle — `CreateRepo`/`DropRepo`/`RenameRepo` (`:324,443,484,580,617`), `AlterRepo` (`repo_admin/admin_repo_durability.rs:172`), `DescribeRepo` (`:269`) | `created_repo`/`dropped_repo`/`renamed_repo`/`altered_repo`/`describe_repo` + detail members | `Direct` (+ optional `op_id`/`ddl_status` for recoverable ALTER) | as #1 | keep `Direct` |
| 3 | Table & index DDL — `admin_ddl/admin_table_index.rs:65,108,168,265,318,381,496,531,594,652,768,837,865,979` (four sites use `admin_result_with_op_id`) | `created_table`/`dropped_table`/`renamed_table`/`created_index`/`dropped_index`/`renamed_index` + `existed`/`unique`/`sorted`/`index_type` | `Direct` (+ `op_id`, `ddl_status`) | as #1 | keep `Direct` |
| 4 | Legacy online migration — `admin_db/admin_migration.rs:253,560,672,716` | `migration_id`/`phase`/`table`/`src_repo`/`dst_repo`/`dst_engine`/`snapshot_lsn`/`last_lsn_applied`/`records_copied`/`shadow_lag`/`tail_drained` | `Direct` | as #1 | keep `Direct` |
| 5 | Users & roles — `admin_ddl/admin_users_roles.rs:68,111,159,198` | `created_user`/`dropped_user`/`granted_role`/`revoked_role`/`user`/`existed` | `Direct` | as #1 | keep `Direct` |
| 6 | Access control — `admin_meta/admin_access.rs:105,211,292,325,351,375,414,504,561,600` | `chmod`/`chown`/`chgrp`/`created_group`/`dropped_group_id`/`renamed_group`/`added_to_group`/`removed_from_group`/`access_tree` | `Direct` | as #1 | keep `Direct` |
| 7 | Validator DDL — `admin_ddl/admin_validator.rs:100,150,169,210,260,328,382,437` | `created_validator`/`dropped_validator`/`renamed_validator`/`bound_validator`/`unbound_validator`/`validators` + `id`/`table` | `Direct` | as #1 | keep `Direct` |
| 8 | Function DDL — `admin_meta/admin_function.rs:139,193,226,262,318,397`, `admin_function_wire.rs:150,177,248,289` | `created_function`/`dropped_function`/`renamed_function`/`created_function_folder`/`renamed_function_folder`/`altered_function`, and the describe/export/check payloads (`name`,`lang`,`origin`,`abi`,`hash`,`size`,`optimize`,`tier`,`state`,`wasm`,`source`,`ok`,`functions`,`imports`,`exports`) | `Direct` | as #1 | keep `Direct`; the describe/export payload is the one candidate for a typed view (fixed member set) |
| 9 | Buffer config — `admin_meta/admin_buffer.rs:66,111,160` | `set_buffer_config`/`alter_buffer_config` + `config` members; `GetBufferConfig` returns the bare config map (`:66`) | `Direct` | as #1 | keep `Direct` |
| 10 | List family — `admin_meta/admin_list.rs:35,53,71,109,173,206,232,254` | `databases`/`repos`/`tables`/`users`/`indexes`/`functions`/`validators`/`function_folders` + `repo`/`table` | `Direct` | as #1 | **proposed id** (one id with a target discriminant), see §4 |
| 11 | Declarative schema — `admin_ddl/admin_schema.rs:579,781,836,923,980` | `set_table_schema`/`add_schema_rule`/`remove_schema_rule`/`get_table_schema` + `repo`/`ok`/`schema`/`schema_version`/`removed` | `Direct` | as #1 | keep `Direct`; `get_table_schema` is a typed-view candidate |
| 12 | Retention & history — `admin_db/admin_retention.rs:60,145` | `set_retention`/`purge_history` + `repo`/`ok`/`purged` | `Direct` | as #1 | keep `Direct` |
| 13 | Replication DDL — `admin_db/admin_replication.rs:155,190,278,313,438,491,766` | `created_replication_profile`/`dropped_replication_profile`/`created_publication`/`dropped_publication`/`created_subscription`/`dropped_subscription`/`altered_subscription` + `existed` | `Direct` | as #1 | keep `Direct` |
| 14 | **List publications / list subscriptions** — `admin_db/admin_replication.rs:332` and `:784` | `publications` / `subscriptions` (arrays of catalogue rows, i.e. user data inside a service wrapper) | `Direct` in **both** codecs (classification: `PendingCarrier`) | Rust: public `execute` rows only — no dedicated reader yet; TS: generic record adapter (`TW/adapters/impl/c4k/query-record.ts:65–74`) | **proposed ids 12/11** — the first allocation (§4) |
| 15 | **Replication status** — `admin_db/admin_replication.rs:809` (named arm) and `:820–862` (numeric arm) | `subscriptions` of **expanded** status rows | `Direct` named; `TypedReply(8)` numeric | Rust `Client::replication_status` → `decode_replication_status` (id 8, `crates/client/shamir-client/src/client/api/replication_status_slot.rs:92–130`); TS `case 8` (`query-record.ts:205–213`) | **registered: id 8** (only the numeric arm) |
| 16 | Interner — `admin_meta/admin_interner.rs:90,176` | `interner_dump`/`interner_touch` + `epoch`/`entries`/`mappings` | `Direct` | as #1 | keep `Direct` |
| 17 | Node-local online backup — `core/admin_dispatch.rs:429–441` | the port's own record (`start`/`status`/`cancel`) | `Direct` | server-owned; not an SDK row | out of scope (server record) |
| 18 | **Changes-since** — `admin_db/admin_retention.rs:241–252` | `changes_since`/`events`/`gap_at`/`visible_through` | `TypedReply(4)` in both codecs (payload-only outside wire mode) | Rust `receipts/client_ops.rs:212`; TS `case 4` | registered: id 4 |
| 19 | **Application-schema migrations** — plan `schema_migration/plan.rs:140`, status `schema_migration/schema_migration.rs:174`, apply `schema_migration/apply/apply_journal.rs:201` | the three DTOs | `TypedReply(6/7/5)` in both codecs | Rust `receipts/schema_migration/{plan,status,apply}.rs`; TS `case 5/6/7` | registered: ids 5/6/7 |
| 20 | Export receipts (ids 0–2) | `ExportStartReceipt`/`ExportStatusReceipt`/`ExportCancelReceipt` | **produced by the server's logical-export service**, not by `DB/execute` (`crates/server/shamir-server/src/boot/config/diagnostics/logical/export_online/{service,registry}.rs`) | Rust `client/session/mux/export.rs:205–232` | registered: ids 0–2; owner lane A5/B3 for the producer |
| 21 | Non-admin engine results — `Read`/`Insert`/`Update`/`Set`/`Delete`/`Call`/`Subscribe`/`Unsubscribe`/`Batch`/`ForEach` | user rows, write rows, subscriptions, nested bodies | `Direct`/`Inserted`/`IdBytes`/`value` | SDK `.rows()`; `$query` path resolution | never a slot (§5) |

`OBSERVED` count check: 93 call sites, 16 files (helper excluded) — the
`grep` families above account for all of them except the online-backup
delegation in `admin_dispatch.rs`, which wraps a server-owned `QueryValue`.

## 3. Embedded projection vs network expectation

`OBSERVED`. Every family above is produced **once**; the reply codec decides
only how the record is written:

* `AdminReplyCodec::Named` (the embedded default, `repo_admin/db_execute.rs:118–126`,
  `core/db_tx.rs:300–306`): a `TypedReply` writes its payload with named members
  (`Q/read/core/query_record.rs:60`), a `Direct` writes its map — the historical
  embedded bytes.
* `AdminReplyCodec::Numeric` (network entries, `db_execute.rs:216–227`,
  `db_tx.rs:375–386`): the wrapper (`Status` + `admin_db/admin_replication.rs:920–950`)
  intercepts the classified family and builds the typed slot; everything else
  delegates unchanged.

The wrapper now routes by the **classification** in
`admin_db/reply_carrier/carrier.rs` (`reply_carrier(op) → AdminReplyCarrier`,
`TypedRecord` / `PendingCarrier` / `NoSlot`), not by a re-derived `BatchOp`
pattern, so:

* `replication_status` → `TypedRecord(8)`, the numeric arm only.
* `list_subscriptions`, `list_publications` → `PendingCarrier`, i.e. the
  identical `subscriptions`/`publications` envelope stays a `Direct` row in both
  codecs until an id exists. They must **never** be promoted to id 8 by
  resemblance.
* A data read of the same table, or a user row carrying a `subscriptions`
  field, is `NoSlot` — no resemblance rule can reach a protocol slot (oracle
  `a_user_row_shaped_like_the_status_envelope_is_not_projected`).

## 4. Proposed carrier ids — for A1, not applied here

`INFERRED`. Each id below is an **allocation request**; A1 owns the registry.
Numbering starts above the last used record id (9/10 are subscription grant
tags at `results[alias].value`, not records), keeps 3 reserved, and never
renumbers an existing id:

| Proposed id | Family | Payload shape to register |
|---|---|---|
| 11 | list subscriptions (#14) | `{0: [catalogue row]}` |
| 12 | list publications (#14) | `{0: [catalogue row]}` |
| 13 | list directory (#10) | `{0: target discriminant, 1: [entry]}` |
| 14 | table/index DDL receipt (#3) | the `created_table`-family receiver fields |
| 15 | repo/DB DDL receipt (#1, #2) | the `created_db`-family receiver fields |
| 16 | access-control receipt (#6) | the `chmod`-family receiver fields |
| 17 | function/validator DDL receipt (#5, #7, #8) | the `created_function`-family |
| 18 | declarative-schema receipt (#11) | the `set_table_schema`-family |
| 19 | retention receipt (#12) | the `set_retention`-family |
| 20 | buffer config (#9) | `{0: config members}` |
| 21 | interner receipt (#16) | the `interner_dump`-family |

A1 may collapse 14–19 into one "admin receipt" id with an op discriminant; the
only constraints this lane depends on are (a) ids are allocated once, (b) the
reserved id 3 stays refused, (c) a family's id is chosen by the **producer**,
never inferred from its payload keys. Until then the families stay
`PendingCarrier` and their bytes are unchanged, so no reader can regress.

## 5. Why "never by resemblance" is load-bearing

`OBSERVED`. Three producers emit the **same** `{"subscriptions": [row…]}`
envelope today: `replication_status` (named arm), `list_subscriptions`, and a
user read of a table with a `subscriptions` field. Only the first has an id, and
the numeric arm of the first deliberately builds `SeedSubscriptionLiveStatus`
from `seed_status_rows` **before** result sizing/stashing
(`admin_db/admin_replication.rs:814–862`). A map-shape rule would:

* project `list_subscriptions` into id 8 and silently hand the client expanded
  status rows for unexpanded catalogue rows;
* project a user row into a protocol slot and lose the user's own field.

The classification is therefore keyed by op, and the three oracles in section 7
pin the three different outcomes for the same bytes.

## 6. Nested and Tx results

`OBSERVED`.

* **Tx**: `tx_execute_with_options` routes through the same wrapper
  (`core/db_tx.rs:375–386`), so a top-level alias answered inside an open
  interactive transaction carries the same typed slot. Pinned by
  `numeric_status_tx_execute_answers_the_typed_id8_slot`.
* **Nested `Batch`/`ForEach`**: the body's per-alias results are lowered into
  the parent's `QueryResult.value` through `to_query_value(&inner_results)`
  (`runner/query_runner/arms_read.rs:201–232`). A `QueryValue` map cannot hold
  the unsigned envelope key (section 1), so a nested typed reply is lowered to
  its **named payload map**; the nested slot does not reach the outer alias.
  Pinned by `nested_status_lowers_to_the_payload_map_not_the_outer_slot`.
  Carrying a nested typed record needs a representation decision (a nested
  record channel, or a nested typed record DTO with unsigned keys) and belongs
  to the integrator with A1 — it is **not** fixed here and no reader may guess
  a nested slot from the payload today.
* **Non-activating aliases**: `filter`/`filter_results` drop an alias that is
  neither `return_result` nor receivable (`control/receipts/propagation.rs:33–56`,
  `exec/batch_execute/executor.rs:713–733`), so a not-returned nested or Tx
  result never reaches a protocol slot.

## 7. Result-size accounting (in this lane)

`OBSERVED defect, fixed`. `ResultSize::result` and `ScopeRowMeter::record_size`
charged a `TypedReply` by converting it through its own `Serialize` — which
selects the numeric `{id: payload}` envelope whenever the wire mode is on.
`QueryValueSerializer::serialize_key` refuses a non-string key
(`runner/query_value_serializer.rs`, `key_to_string`), the conversion therefore
failed and `.unwrap_or(QueryValue::Null)` charged a bare `Null`: a 16 KiB
changes-since or a full status listing was charged ~64 bytes on the numeric
path. The charge is now computed from the NAMED payload view
(`ResultSize::typed_reply`, `with_named_mode`) and both call sites delegate to
it, so the estimate is codec-independent and proportional. Oracles:
`typed_reply_charge_is_codec_independent` (same charge inside and outside wire
mode) and `typed_reply_charge_grows_with_the_payload_and_covers_the_bytes`
(grows with the payload, covers both the numeric envelope and the named payload,
and the per-record meter equals the result estimate).

Not changed: the remaining envelope constants (`assembled`, pagination, stats
shells) are pre-existing estimators with their own exact oracles.

## 8. Boundaries this lane did NOT touch (owner questions §5 of the plan)

* **Q1** outer request/reply/error/push envelopes — untouched
  (`C/common/messages`, client muxes).
* **Q2** SCRAM/resume/token-login grammars — untouched.
* **Q3** observability HTTP bodies — untouched.
* **Q4** the napi serialized `Buffer` ABI — untouched; this lane only states
  which record the Rust engine produces.
* **Q5** shell output/JSON — untouched.
* **Q6** replication event interior — untouched (no event bytes changed).
* **Q7** local contracts (WASM guest, migration journal, catalogue rule
  persistence, HMAC canonical input, ticket plaintext) — untouched: no
  `Direct` record's bytes changed anywhere in this lane.

## 9. Oracles added (all in this lane)

| Oracle | Pins |
|---|---|
| `carrier_tests::status_family_is_the_live_typed_record` | the registered family's op→id mapping |
| `carrier_tests::list_families_stay_pending_although_they_share_the_status_envelope` | no resemblance-based promotion |
| `carrier_tests::a_data_read_of_the_same_table_is_never_a_slot` | a data op is `NoSlot` |
| `carrier_tests::registered_families_keep_their_own_ids` | ids 4/5/6/7 per producer arm |
| `carrier_tests::no_classification_yields_the_reserved_id` | id 3 is unreachable |
| `slot_tests::numeric_status_execute_answers_the_typed_id8_slot` | Execute producer → id 8 slot reader, shared empty vector bytes |
| `slot_tests::numeric_status_tx_execute_answers_the_typed_id8_slot` | the Tx entry point answers the same slot |
| `slot_tests::multiple_aliases_keep_status_and_list_in_their_own_carriers` | two aliases, two carriers; the pending family is codec-independent |
| `slot_tests::named_status_stays_the_direct_envelope` | the embedded/network split |
| `slot_tests::a_user_row_shaped_like_the_status_envelope_is_not_projected` | user data is never a slot |
| `slot_tests::nested_status_lowers_to_the_payload_map_not_the_outer_slot` | the nested boundary that still needs a decision |
| `budgets::typed_reply_charge_*` (2) | increasing typed payloads stay charged, in both modes |

## 10. Handover

1. **A1**: allocate §4 (or collapse it) before any family moves off
   `PendingCarrier`; the wrapper and the register in
   `admin_db/reply_carrier/carrier.rs` are the two places to update together.
2. **Integrator**: nested typed replies (§6) need a representation decision;
   until then the nested payload map is the documented, pinned behaviour.
3. **B1/B2/A2**: the readers for ids 4–8 exist and are listed in §2; the
   list families have no dedicated reader yet, so their migration is a
   producer+reader pair once A1 allocates.
