# FK1 addendum — map-valued results on the numeric wire

Task #2377 stage 1 (design only). Extends `field-id-wire.md` without changing it. The A3 register `docs/dev-artifacts/reports/2026-12-14-service-payloads.md` (21 families, §4 allocation request) and the operating subset `crates/engine/shamir-db/src/shamir_db/execute/admin_db/reply_carrier/carrier.rs` are binding inputs: this addendum maps every inventory row onto that register and reuses its proposed ids and DTO names instead of inventing new ones. Every file:line below was read on this worktree unless marked UNVERIFIED.

## 1. Inventory — rebuilt from the real call sites

Classification: **refused** = a nested map or array-of-maps hits `admin_payload_dval` (`execute/core/helpers.rs:31–44`, code `unsupported_operation`); **degraded** = a flat top-level map is flattened to a nameless declaration-order `DVal::Array` by `admin_payload_record` (`helpers.rs:52–63`); **typed** = already a `TypedReplyDto` via `admin_typed_result` (`helpers.rs:142–161`). Third refusal point on the call path: `query_value_to_dval` refuses `QueryValue::Map` (`helpers.rs:573`), reached from `execute/core/function_invoker.rs:66–74`.

Refused (12 sites + the call path):

| Site | Payload | Notes |
|---|---|---|
| `admin_meta/admin_buffer.rs:66,111,160` | nested `config` map (at :58,:114,:163 via `to_qv(&dto_from_storage(..))`) | SET (:108) and ALTER (:155) mutate the table BEFORE the reply build fails — the op commits, the reply is lost; no test pins this |
| `admin_meta/admin_list.rs:110` Users | array of principal maps | |
| `admin_meta/admin_list.rs:219` Functions | array of `{name,kind}` maps | |
| `admin_meta/admin_list.rs:245` Validators | array of maps with nested `bound_in` list | |
| `admin_meta/admin_function_wire.rs:150` DescribeFunction | nested `tier` (:127–133) and `state` (:136–143) maps | |
| `admin_ddl/admin_validator.rs:437` ListValidators | array of `{validator_id,priority}` binding maps | |
| `admin_meta/admin_access.rs:600` AccessTree | nested tree map (`QueryValue::from(tree)`) | |
| `admin_db/admin_replication.rs:360` ListPublications, `:812` ListSubscriptions | arrays of catalogue record maps | `PendingCarrier` in `carrier.rs:57–59`; pinned by `tests/admin_db/publication_subscription_tests.rs` |
| `repo_admin/admin_repo_durability.rs:172` ALTER, `:269` **DescribeRepo** | nested `durability` / `durability_override` maps built by `repo_admin/repo_durability/record.rs:49,85` | |
| call path: `function_invoker.rs:69–74` | guest map return → `helpers.rs:573` refusal | symmetric collapse: `dval_to_query_value` (`helpers.rs:527–538`) turns `DVal::Map` into `Null` |

Degraded (flat maps → nameless array, ~74 sites in 14 files): `admin_db/admin_db_repo.rs` (10), `admin_db/admin_migration.rs` (4), `admin_db/admin_retention.rs` (2), `admin_db/admin_replication.rs` (8 DDL acks: 170,205,306,341,466,519,794,837), `admin_ddl/admin_index_ops.rs` (6, incl. the three `admin_result_with_op_id` sites), `admin_ddl/admin_table_index.rs` (8), `admin_ddl/admin_users_roles.rs` (4), `admin_ddl/admin_validator.rs` (7 DDL acks), `admin_meta/admin_access.rs` (9 chmod-family acks), `admin_meta/admin_list.rs` (4: Databases :36, Repos :54, Tables :72, FunctionFolders :267 — lists of strings, flat), `admin_meta/admin_function.rs` (6 — all flat, per the A3 register row #8), `admin_meta/admin_function_wire.rs` (3: export :177, check :248, alter :289 — flat), `core/admin_dispatch.rs:448` (online-backup delegation). The six `admin_function.rs` sites were checked: flat.

Typed (already fine): `admin_ddl/admin_schema.rs` 5 sites (id 18), `admin_meta/admin_describe.rs:223` (id 25), `admin_meta/admin_interner.rs:97,234` (id 21), `admin_meta/admin_list.rs:187` (id 13), replication status numeric arm → typed id 8 (`carrier.rs:60–62`; `StatusCodecAdminExecutor`, `admin_db/admin_replication.rs:960–976` building `SeedRepositoryStatusLive`).

Dropped from the earlier draft (not replies): `repo_admin/quarantine_helpers/admin_replication.rs:189,305` and `execute/replication_seed/catalogue.rs`, `control.rs` — catalogue-row writes / an owner guard; `replication_seed/status.rs` feeds the already-typed id-8 arm.

## 2. Wire shapes per class

**(a) User data maps (Call / procedure returns).** Encoded as `resultValue` `DVal` with `K(F)` keys in the producing repo's dictionary (parent §A `DVal` rule; `CallOp.repo` supplies the scope, parent §13). **Registration rule (binding reading of parent §13 + §B.2):** the server never auto-mints a guest output key and never sends a touch (ops 60/61 are confined to a standalone control batch, parent §B.2). A guest-produced map key must ALREADY be a registered field spelling of the producing repo's published dictionary — registered by an explicit earlier op (e.g. a data write or an explicit dictionary touch control batch). An unregistered key ⇒ the reply fails with typed `WireFault` code 1 `unknown_field_id` naming the offending key index (parent §15 layout), never a name and never a raw guest map. **Decode side:** the host/client projection `DVal::Map → QueryValue::Map` (local adapters only; today's `dval_to_query_value`, `helpers.rs:527–538`) needs FieldId→spelling from the producing repo's published dictionary — read from the per-(db,repo) interner mirror, parent §B table row 1 (`shamir-client` `interner_cache/cache.rs`, cited there; UNVERIFIED by direct read this session). A missing id on decode triggers parent §B.4: one explicit refresh of the producing repo, retry decoding the buffered result, else fail closed.

**(b) System / admin maps (closed member sets).** Typed reply DTOs with numeric member indexes, keyed on the **producing op** (`carrier.rs` model — never by payload shape). Mapped to the A3 register:

| Family | Register reuse | Carrier edit |
|---|---|---|
| ListSubscriptions / ListPublications | ids **11 / 12** (A3 §4 rows 1–2), payload `{0:[catalogue row]}` with typed catalogue rows | `carrier.rs:57–59`: `PendingCarrier` → `TypedRecord` |
| List directory (Users/Functions/Validators/FunctionFolders, `admin_list.rs:110,219,245,267`) | id **13** is TAKEN (ListIndexes); the A3 §4 row "list directory `{0:target,1:[entry]}`" must move to a fresh id — **OPEN QUESTION 1** which | new `ListOp` discriminant member |
| Buffer config GET/SET/ALTER (`admin_buffer.rs:66,111,160`) | A3 §4 id **20** `{0:config members}` | op-kind member for SET/ALTER echo |
| DescribeFunction (`admin_function_wire.rs:112–150`) | A3 family #8 "describe payload is the one candidate for a typed view"; A3 §4 id **17** covers function/validator DDL receipts — describe gets its own id or joins 17 — **OPEN QUESTION 2** | |
| AccessTree (`admin_access.rs:600`) | no A3 id; A3 family #6 kept `Direct`; needs a new id — **OPEN QUESTION 3** | recursive typed DTO (db/repo/table/role names are object names, not field paths — parent §11) |
| DescribeRepo / durability (`admin_repo_durability.rs:172,269`) | A3 family #2 / §4 id **15** (repo/DB DDL receipt) — whether durability rides 15 or a new id — **OPEN QUESTION 4** | |
| ListValidators bindings (`admin_validator.rs:437`) | A3 §4 id **17** family | `{0:[binding],1:table}` |
| Replication status | **id 8, already registered** — earlier draft's proposed id 31 withdrawn | none |

**(c) Open string-keyed maps: none remain.** Guest keys are field spellings (class a); every admin family above is closed. `CallOp` params / validator artifacts stay per parent §13.

## 3. Concrete edits

- **ReplyTypeId** (`crates/query/shamir-query-types/src/read/receipts/typed_reply_id.rs:1–33`): real pins are 0–8, 13, 18, 21, 25 (confirmed against `typed_reply_id.rs` and TS `crates/client/shamir-client-ts/src/core/support/wire-dict/adapters/impl/c4k/query-record.ts:202–207` `TYPED_REPLY_IDS`); **22–24 are ROW tags, not reply ids** (parent §14). The unallocated A3 §4 ids 11, 12, 14–17, 19, 20 are the first candidates — **OPEN QUESTION 5 (owner)**: do they stay reserved for their A3 families (so this stage allocates 11/12/20 and requests new numbers above 25 for access_tree / describe / directory), or are unclaimed register ids free for reassignment? Lane 1 freezes the final numbers; this doc pins none.
- **DTO files — placement.** `crates/query/shamir-query-types/src/read/receipts/` has exactly **7 direct entries today** (`mod.rs`, `dependency_failure.rs`, `schema_receipt.rs`, `typed_reply_dto.rs`, `typed_reply_dto_decode.rs`, `typed_reply_id.rs`, `typed_reply_id_decode.rs`) — at the limit. New DTOs go in a new subfolder `read/receipts/service/` with 7 entries: `mod.rs` (re-exports only) + `describe_function.rs`, `list_directory.rs`, `access_tree.rs`, `buffer_config.rs`, `replication_catalogue.rs` (publications/subscriptions), `repo_receipt.rs` (describe-repo/durability; validator-binding DTO lives in `list_directory.rs`). Goldens join the existing Rust tests area: `src/read/tests/receipts/service_receipt_tests.rs` (same pattern as `schema_receipt_tests.rs:19–98`: round-trip, named-frame refusal, strict-member refusal, absent-vs-nil).
- **reply_carrier edits** (`execute/admin_db/reply_carrier/`): `carrier.rs` — replace the two `PendingCarrier` arms with `TypedRecord` for the frozen ids; add arms for the newly frozen families (DescribeFunction, ListValidators, AccessTree, buffer-config ops, DescribeRepo/ALTER durability, List directory); `mod.rs` unchanged; `tests/carrier_tests.rs` and `tests/slot_tests.rs` rows that pin `PendingCarrier` / id-8-only classification flip accordingly.
- **Producer edits** (lane 3): `admin_buffer.rs` (build the id-20 DTO; note SET/ALTER already mutated — the DTO must be buildable from the same in-memory state so the reply can no longer fail after a committed mutation), `admin_list.rs` (directory DTO), `admin_function_wire.rs:112–150`, `admin_validator.rs:415–437`, `admin_access.rs:567–601`, `admin_repo_durability.rs:160–275`, `core/function_invoker.rs` + `helpers.rs` (class (a) map decode in `dval_to_query_value`, removal of the interim text refusal in `admin_payload_dval` once the last family is typed).
- **TS registry edit** (lane 5): `crates/client/shamir-client-ts/src/core/support/wire-dict/adapters/impl/c4k/query-record.ts` — extend `TYPED_REPLY_IDS` (:202–207) and the decode switches (:757–766, :794–807 observed) with the frozen ids; project DTOs to plain JS objects with client-side display names; class-(a) map rows: translate `K(F)` keys via `FieldMap`, unknown id ⇒ typed fault object.
- **Tests that FLIP when the refusal is replaced**: `crates/engine/shamir-db/tests/ddl_wire_e2e/helpers.rs:277` and `tests/query_dml/changefeeds/support/row_util.rs:128` document/assert the `unsupported_operation` map refusal; `tests/functions/stored_proc_e2e.rs` pins the call-map refusal; `execute/replication_seed/tests/quarantine_reads_tests.rs` and `binding_lifecycle_tests.rs` reference the refusal text; `tests/admin_db/publication_subscription_tests.rs` pins the current lists (UNVERIFIED exact line in this session — implementing lane re-checks); `execute/admin_db/reply_carrier/tests/{carrier,slot}_tests.rs` pin `PendingCarrier` and the typed-id mapping. Each flips to asserting the new typed record with the same intent; nothing is weakened.

## 4. Test plan

1. **Shared vectors** (lane 1): per frozen ReplyTypeId — positive, duplicate member, unknown member, trailing bytes, wrong role; class-(a) vectors: map return with nested maps/arrays, unregistered-key fault (`unknown_field_id`), missing vs nil member.
2. **Rust goldens**: `read/tests/receipts/service_receipt_tests.rs` (pattern above); call-path tests in `shamir-db` proving a registered-key guest map encodes with `K(F)` and an unregistered key fails closed with code 1 and zero data frames.
3. **TS parity** (lane 5/8): decode the same vectors through `query-record.ts` into projected objects; bigint keys; fault parity with Rust.
4. **e2e** (lane 9): byte-tap walk (parent §E) covers the new receipt tags and a `K(F)` map inside a Call result BIN; the mutation sweep adds "map member mutated to a string key" as a refusal case.

## 5. Lane split (disjoint write sets)

1. **Lane 1 first** — registry freeze: `shamir-query-types` (`read/receipts/**` incl. new `service/`), `shamir-wire-derive`, generated TS `core/support/wire-dict/ids/**`, shared vectors. Nothing lands before the freeze.
2. **Lane 3** — `crates/engine/shamir-db/src/shamir_db/execute/**` (helpers, function_invoker, all producer files above) + `reply_carrier` edits + the `shamir-db` test flips listed in §3.
3. **Lane 4** — `crates/query/shamir-query-builder/**`, `crates/client/shamir-client/**` (typed reply projection, map navigation, dictionary decode).
4. **Lane 5** — `crates/client/shamir-client-ts/src/core/support/wire-dict/adapters/**`, `core/builders/**`, decoder.
5. **Lane 8** — remaining `crates/client/shamir-client-ts` tests/fixtures. **Lane 9** — `crates/devtools/shamir-e2e/**` last, against integrated semantics.

## 6. Open questions for the owner

1. Which fresh id carries the List directory family (id 13 is taken by ListIndexes)?
2. DescribeFunction: own id, or fold into A3 §4 id 17 (function/validator receipts)?
3. AccessTree: new id and DTO member set (db/repo/table/role as members vs an entry list)?
4. DescribeRepo + durability: ride A3 §4 id 15 or a dedicated id?
5. Are the unallocated A3 §4 ids 11, 12, 14–17, 19, 20 reserved for their registered families, or free for reassignment by this stage?
6. SET/ALTER buffer-config: confirm the reply DTO must be buildable from the post-mutation state (op commits today before the reply fails).

## 7. Errata from the second review (implementing lanes re-verify these before coding)

1. Placement: `read/receipts/` and `read/` both hold 7 entries, so a new `receipts/service/` subfolder is an eighth entry and fails the layout gate. The freeze lane moves existing receipt files into a subfolder first (or chooses another home) and counts the entries before adding files.
2. Refused, not degraded: chmod / chown / chgrp acks (`admin_access.rs:105-108, 211-214, 292-295`, the mutation commits first at `:99-103, 205-209, 286-290`), the named `replication_status` arm (`admin_replication.rs:837`, id 8 only on the numeric codec), BackupStatus with its nested `progress` map (`core/admin_dispatch.rs:448`, `backup_online/admin_port.rs:103,124`). The refused set is therefore 18 `admin_result` sites plus the call path; the degraded count is about 72 sites in 13 files. Every refusal that commits before replying is a correctness hazard to cover with a test (mutation applied, reply refused).
3. Register: the AccessTree row maps to A3 id 16 (family 6 lists `access_tree`); ask whether id 16 covers the whole family. DescribeRepo needs a named DTO and member list (file `repo_receipt.rs`, durability builder `repo_durability/record.rs:59-86`, catalogue builder `:49`).
4. Flip list corrections: the publication test lives at `src/shamir_db/tests/ddl_contracts/replication/publication_subscription_tests.rs` (`:49-52, 92-94, 243-244`); buffer config IS pinned (`tests/access/meta_refusals/meta_read_refusal_tests.rs:245-249`); further refusal pins: `meta_read_refusal_tests.rs:319-322`, `admin_access_validation_tests.rs:784-796`, `tests/rename_repo_e2e/durability_override.rs:44,77,691`, `resync_quarantine_tests.rs:68,308`, `durability_predicate_tests.rs:109`, `ddl_contracts/schema_migrations/status_plan/catalogue_lifecycle_tests.rs:162,253`.
5. Citations: `reply_carrier/carrier.rs` `PendingCarrier` arms are `:63-64` (not `:57-59`); buffer ALTER mutation is `admin_buffer.rs:156-159`.
6. Lane 5 (TS) write set also covers `core/support/{field-map,interner-ops}.ts` and `core/client/client-internals.ts` (class (a) key decode), outside `adapters/**` and `core/builders/**`: state the disjointness against the other TS lanes when the lanes are cut.

## 8. Frozen ids (task #2377 stage 2 � registry freeze)

**Binding.** `crates/query/shamir-query-types` owns the Rust numeric codec and
DTOs. The ids, member indexes and tag values below are frozen; reader and
producer lanes implement them verbatim. Backward compatibility is deliberately
broken (owner decision). All new DTOs live under
`crates/query/shamir-query-types/src/read/receipts/service/` (the fresh id 27
backup family lives in `read/receipts/base/backup_receipt.rs` because
`receipts/service/` is at the seven-entry layout limit) and use the
`numeric_serde_fields!` / `numeric_u8_enum!` helpers in
`read/receipts/base/numeric_wire.rs`; named mode is refused, unknown/duplicate
members, trailing bytes and wrong-role payloads are refused, and absent members
remain distinct from explicit nil (`Option<Option<T>>` double options).

### Final id table (`ReplyTypeId`)

| Id | Variant | Family / producing op | Payload DTO (member layout) |
|---|---|---|---|
| 11 | `ListSubscriptions` | `ListSubscriptions` | `ListSubscriptionsReceipt` `{0: [SubscriptionCatalogueRow]}` |
| 12 | `ListPublications` | `ListPublications` | `ListPublicationsReceipt` `{0: [PublicationCatalogueRow]}` |
| 14 | `TableIndexDdlReceipt` | **reserved** for A3 table/index DDL receipts; refused on decode | none yet |
| 15 | `RepoReceipt` | `DescribeRepo` and the durability `AlterRepo` | `RepoReceiptDto` `{0: op_kind, 1: payload}` (0 DescribeRepo, 1 AlterRepoDurability) |
| 16 | `AccessTree` | `AccessTree`, `Chmod`, `Chown`, `Chgrp` | `AccessReceiptDto` `{0: op_kind, 1: payload}` (0 AccessTree, 1 Chmod, 2 Chown, 3 Chgrp) |
| 17 | `FunctionValidatorReceipt` | `DescribeFunction` and `ListValidators` | `FunctionValidatorReceiptDto` `{0: op_kind, 1: payload}` (0 DescribeFunction, 1 ListValidators) |
| 19 | `RetentionReceipt` | **reserved** for A3 retention receipts; refused on decode | none yet |
| 20 | `BufferConfig` | `Get`/`Set`/`AlterBufferConfig` | `BufferConfigReceipt` |
| 26 | `ListDirectory` | List directory Users/Functions/Validators/FunctionFolders | `ListDirectoryReceipt` `{0: target, 1: [entry]}` |
| 27 | `BackupReceipt` | `StartBackup`, `BackupStatus`, `CancelBackup` | `BackupReceiptDto` `{0: op_kind, 1: payload}` (0 Start, 1 Status, 2 Cancel) |

Existing ids stay unchanged: 0-2, 4-8, 13, 18, 21, 25. Id 3 stays a refused
reserved tombstone. **22-24 are row tags, never reply ids.** Id 27 is the
fresh backup receipt (lane mapack); ids 14 and 19 remain reserved and
decode-refused.

### Frozen member tables

* **11 `ListSubscriptionsReceipt`** `{0: [SubscriptionCatalogueRow]}`
  * `SubscriptionCatalogueRow` 0 `name`, 1 `upstream`, 2 `publication`,
    3 `profile`, 4 `binding_version`, 5 `binding_generation`,
    6 `binding_destinations` (`[BindingDestination {0 db, 1 repo}]`),
    7 `state`, 8 `seed_receipt?`, 9 `resync_from_receipt?`,
    10 `quarantined?`, 11 `last_terminal_reason?`, 12 `status_message?`,
    13 `seed_resume_validated?`.
  * `SeedReceiptRow` 0 `artifact_digest`, 1 `source_db`, 2 `source_repo`,
    3 `source_identity` (`SeedIdentityRow {0 lineage_id:[u8;16], 1 history_epoch}`),
    4 `schema_digest`, 5 `source_version`, 6 `local_baseline`.
  * Optional catalogue members are double options (`None` omitted, `Some(None)`
    explicit nil, `Some(Some(v))` value).
* **12 `ListPublicationsReceipt`** `{0: [PublicationCatalogueRow]}`
  * `PublicationCatalogueRow` 0 `name`, 1 `scopes`.
  * `PublicationScope` 0 `db`, 1 `repo?`, 2 `table?` (double options).
* **15 `RepoReceiptDto`** `{0: op_kind, 1: payload}`
  * op-kind 0 `DescribeRepoReceipt`: 0 `describe_repo`, 1 `repo` (the database
    name, matching the production record key), 2 `engine`, 3 `path?`,
    4 `durability`, 5 `durability_override?`, 6 `lineage_id?`, 7 `history_epoch?`.
  * op-kind 1 `AlterRepoDurabilityReceipt`: 0 `altered_repo`, 1 `altered`,
    2 `durability`.
  * `RepoDurability`: 0 `wal_commit?`, 1 `wal_retention_max_bytes?`,
    2 `on_wal_retention_exceeded?`, 3 `replication_serve?`.
  * Tag mappings: `RepoWalCommit` 0 buffered / 1 synced;
    `RepoRetentionOverflow` 0 refuse_writes / 1 declare_gap;
    `RepoReplicationServe` 0 durable / 1 completed_reseed.
* **16 `AccessReceiptDto`** `{0: op_kind, 1: payload}` (lane mapack turns
  the id-16 payload into an op-kind-keyed receipt like ids 15 and 17; the
  existing AccessTree vectors, decoders and goldens are migrated to op-kind 0
  in one consistent change).
  * op-kind 0 `AccessTreeReceipt` (`AccessTree`): 0 `resources`
    (`AccessTreeNode`), 1 `functions` (`[AccessTreeNode]`), 2 `principals`
    (`AccessPrincipals {0 users, 1 groups}`).
  * op-kind 1 `ChmodAckReceipt` (`{0: resource, 1: mode}`), op-kind 2
    `ChownAckReceipt` (`{0: resource, 1: owner}`), op-kind 3
    `ChgrpAckReceipt` (`{0: resource, 1: group}`; explicit nil when cleared).
    `resource` is the typed `ResourceRef` member; `mode` is `u16`, `owner` is
    `u64`. The three access handlers build the DTO from the same in-memory
    values they used for the mutation so the reply cannot fail after the
    commit.
  * `AccessTreeNode` (recursive): 0 `name`, 1 `kind`, 2 `owner`,
    3 `owner_name?`, 4 `group?`, 5 `group_name?`, 6 `mode`, 7 `setuid`,
    8 `children?` (`[AccessTreeNode]`), 9 `builtin?`. `db`/`repo`/`table`/role
    names are object-name strings, never field paths.
  * `AccessPrincipal` 0 `id`, 1 `name`; `AccessGroup` 0 `id`, 1 `name`,
    2 `members`.
* **17 `FunctionValidatorReceiptDto`** `{0: op_kind, 1: payload}`
  * op-kind 0 `DescribeFunctionReceipt`: 0 `name`, 1 `lang`, 2 `origin?`,
    3 `abi?`, 4 `hash?`, 5 `size?`, 6 `optimize` (`FunctionTierMode`),
    7 `tier?` (`DescribeFunctionTier`), 8 `state` (`DescribeFunctionState`).
  * `DescribeFunctionTier` 0 `tier` (`FunctionTierKind`), 1 `mode`,
    2 `calls_observed`, 3 `upgrade_state` (`FunctionUpgradeState`).
  * Tag mappings: `FunctionTierKind` 0 Fast / 1 Optimized;
    `FunctionTierMode` 0 Auto / 1 Now / 2 Never;
    `FunctionUpgradeState` 0 Idle / 1 Scheduled / 2 Failed / 3 Done /
    4 Exhausted.
  * `DescribeFunctionState`: 0 kind (0 loaded, 1 unloadable, 2 corrupt);
    member 1 reason (unloadable) or expected hash (corrupt); member 2 actual
    hash (corrupt).
  * op-kind 1 `ListValidatorsReceipt`: 0 `validators` (`[ValidatorBindingRow]`),
    1 `table`; `ValidatorBindingRow` 0 `validator_id`, 1 `priority`.
* **20 `BufferConfigReceipt`**
  * 0 `config?` (`BufferConfigDto` or nil), 1 `op_kind` (`BufferConfigOpKind`:
    0 Get, 1 Set, 2 Alter), 2 `table`, 3 `repo`.
  * **Producer requirement:** SET/ALTER build this payload from the
    post-mutation in-memory state so the reply cannot fail after a committed
    mutation (owner decision 3).
* **26 `ListDirectoryReceipt`** `{0: target, 1: [entry]}`
  * Target tags are the `ListOp` numeric variant tags: 4 Users (entries
    `UserDirectoryEntry` 0 `name`, 1 `principal64`, 2 `superuser`, 3 `database?`),
    5 Functions (`FunctionDirectoryEntry` 0 `name`, 1 `kind`), 6 Validators
    (`ValidatorDirectoryEntry` 0 `id`, 1 `name`, 2 `kind`, 3 `bound_in`),
    7 FunctionFolders (entries are strings).
  * The entry role is chosen by target; a mismatched entry shape or an unknown
    target is refused.
* **27 `BackupReceiptDto`** `{0: op_kind, 1: payload}`
  * op-kind 0 `StartBackupReceipt`: 0 `backup_id`, 1 `destination`.
  * op-kind 1 `StatusBackupReceipt` (held boxed in the Rust enum to keep the
    variant size small): 0 `backup_id`, 1 `destination`,
    2 `dest_dir?`, 3 `started_at_unix_ns`, 4 `running`, 5 `cancel_requested`,
    6 `stage`, 7 `progress`, 8 `excluded_repos`, 9 `repos_in_snapshot`,
    10 `repos_created_during`, 11 `last_error?`, 12 `schedule?`. Optional
    members are double options (absent omitted, `Some(None)` explicit nil).
  * `BackupProgress`: 0 `stage`, 1 `failed_stage?`, 2 `started_at_unix_ns`,
    3 `per_repo` (`[BackupRepoProgress {0 repo, 1 bytes_hashed, 2 files_hashed}]`),
    4 `last_error?`.
  * `BackupSchedule`: 0 `enabled`, 1 `interval_seconds`, 2 `window?`,
    3 `keep_last`, 4 `run_on_start`, 5 `next_run_unix_ns?`, 6 `last_run?`
    (`BackupScheduleLastRun {0 started_at_unix_ns, 1 result, 2 stage, 3 reason?}`),
    7 `runs` (`BackupScheduleRuns {0..7: scheduled_started,
    scheduled_skipped_busy, scheduled_skipped_window, scheduled_failed,
    scheduled_completed, failure_streak, retention_deleted, retention_failed}`).
  * op-kind 2 `CancelBackupReceipt`: 0 `cancelled`.
  * The backup handler builds this record from the port's result; carrier.rs
    classifies the backup trio as `TypedRecord(ReplyTypeId::BackupReceipt)` and
    refuses non-System/non-Admin actors with a typed `access_denied` error
    before resolving the port.

### Flip points (the six open questions closed by defaults)

1. **List directory fresh id** � frozen at **26**; id 13 remains `ListIndexes`.
   Flip in `typed_reply_id.rs`, `typed_reply_id_decode.rs`, `typed_reply_dto.rs`,
   `typed_reply_dto_decode.rs` and the manifest (`manifest.rs`,
   `slot_manifest.txt`).
2. **DescribeFunction** � rides **17** as op-kind 0 (own member table above);
   ListValidators is op-kind 1.
3. **AccessTree** � register row **16** verified in the A3 register (family #6
   lists `access_tree`); recursive node member table above.
4. **DescribeRepo/durability** � rides **15** as op-kind 0/1.
5. **Reserved A3 �4 ids** � 11, 12, 15, 16, 17, 20 are live for exactly their
   registered families; 14 and 19 stay reserved and decode-refused until their
   producer lanes land.
6. **Buffer SET/ALTER** � reply DTO frozen here; the post-mutation-state
   producer rule is recorded under id 20 for the producer lane.

### Registry, snapshot and vector locations

* Rust registry/DTOs: `crates/query/shamir-query-types/src/read/receipts/`.
* Shared vectors: `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`
  (per new id: accept, duplicate member, unknown member, trailing bytes, wrong
  role).
* Snapshot: `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`.
* Slot manifest: `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/removal_register/slot_manifest.txt`
  (id 27 raises the pinned slot count from 112 to 113).
* Goldens: `crates/query/shamir-query-types/src/read/tests/receipts/service_receipt_tests.rs`.
