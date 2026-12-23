# WIRE-DICT-2 step 4 — grammar and conversion plan

**Status: design only.** “Observed” is grounded in this checkout; “proposed” is a
future numeric grammar, not current production behavior. This document records
no implementation or local verification run. References are repository-relative.

## 1. Observed named shape and call path

This section records current named-path observations; numeric rules in section 2
are proposals.

### Call path and serializers/deserializers

- Client request body: `crates/client/shamir-client/src/client/api/request.rs:542-546`
  calls `encode_named_into`; the envelope is also encoded with it at `:556-562`.
- Client reply: `crates/client/shamir-client/src/client/api/request.rs:680-684` calls
  `rmp_serde::from_slice::<DbResponse>` at `:683`.
- Server request: `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:563-575`
  validates aliases then calls `rmp_serde::from_slice` at `:564-566`.
- Server replies use `rmp_serde::to_vec_named` for errors at
  `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:569-575`
  and normal replies at `:837-841`. These are the observed named caller paths;
  they do not establish a production `is_wire_mode()` selector.
- Parent implementations: `BatchRequest` derives Serialize+Deserialize
  (`crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs:51-53`);
  `BatchResponse` derives both (`crates/query/shamir-query-types/src/ops/batch/req/batch_response.rs:29-30`);
  `WriteResult` derives both (`crates/query/shamir-query-types/src/ops/write/write_result.rs:7-9`).

### TableRef

On the current named path, `Serialize` emits a bare table string iff
`repo == "main"`; otherwise it emits the two-element `(repo, table)` sequence
(`crates/query/shamir-query-types/src/ops/table_ref.rs:42-50`). `Deserialize`
accepts a bare string, a sequence (reading `repo`, then `table`), and the explicit
map `{ "repo": string, "table": string }`; that map form is accepted only by
Deserialize and is never emitted. In the map, `repo` is optional/defaults to
`main`, `table` is required, and duplicate or unknown keys reject
(`:63-109`). There are no Serde aliases on the fields. The sequence visitor
reads two elements but does not explicitly check for surplus elements; exact
surplus-element acceptance remains open. Real parents include `ReadQuery.from`
(`crates/query/shamir-query-types/src/read/core/read_query.rs:13-23`) and
`InsertOp.insert_into`, `UpdateOp.update`, `SetOp.set`, and
`DeleteOp.delete_from`
(`crates/query/shamir-query-types/src/ops/write/types.rs:82-168`). The
adjacent `BatchRequest` container has `deny_unknown_fields`
(`crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs:51-53`);
its `queries` alias keys are dynamic strings, not field aliases.

### BatchOp

`BatchOp` declares 93 newtype variants in
`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs:52-243` (first
`Read(ReadQuery)` at `:54-56`; final eight `StartExport`, `ExportStatus`,
`CancelExport`, `CancelRequest`, `CancelTx`, `CancelCursorAdmin`,
`ListShapeStats`, `ResetShapeStats` at `:219-242`). Its handwritten Serialize
forwards each ordinary typed payload map (`:263-345,361-369`), so ordinary
variants are map-unions, not externally tagged. Exceptions: `ApplicationSchema`
writes keys `application_schema`, `operation`, `payload` (`:346-360,674-687`);
`CancelRequest`, `CancelTx`, and `CancelCursorAdmin` write one-key maps
(`:370-384`). Thus `CancelTx(7)` is `{"cancel_tx":7}`. The snapshot records
these distinctions at
`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:3398-3405`.

Handwritten Deserialize reads `(String, QueryValue)` entries into a map
(`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs:388-424`), checks
nested caps (`:425-428`), picks known keys (`:429-438`), strips the
application-schema marker (`:439-444`), then dispatches to typed DTOs
(`:445-665`). `Update` plus `Set` selects `Update`; other multiple recognized
discriminators reject (`:429-438`). Cancel* helper DTOs deny unknown fields
(`:245-261`). There are no `#[serde(alias)]` declarations on BatchOp; each
ordinary variant uses its selected DTO's current field keys and Serde behavior.
Repeated keys ordinarily collapse under the intermediate map's insertion
semantics (except explicitly guarded duplicate discriminators); the named
container's own duplicate behavior is covered separately below.
The current named discriminator key set is exactly the `op_kind` table
(`crates/query/shamir-query-types/src/ops/batch/ops/op_kind.rs:17-111`):
`from`, `insert_into`, `update`, `delete_from`, `create_db`, `drop_db`,
`create_repo`, `drop_repo`, `rename_repo`, `alter_repo`, `rename_db`,
`create_table`, `drop_table`, `rename_table`, `create_index`, `drop_index`,
`rename_index`, `set_buffer_config`, `get_buffer_config`,
`alter_buffer_config`, `start_migration`, `commit_migration`,
`rollback_migration`, `migration_status`, `create_user`, `drop_user`,
`grant_role`, `revoke_role`, `list`, `chmod`, `chown`, `chgrp`,
`create_group`, `drop_group`, `rename_group`, `add_group_member`,
`remove_group_member`, `access_tree`, `create_function`, `drop_function`,
`rename_function`, `describe_function`, `export_function`, `check_function`,
`alter_function`, `create_validator`, `drop_validator`, `rename_validator`,
`bind_validator`, `unbind_validator`, `list_validators`, `set_table_schema`,
`add_schema_rule`, `remove_schema_rule`, `get_table_schema`, `describe_table`,
`describe_repo`, `create_function_folder`, `rename_function_folder`,
`interner_dump`, `interner_touch`, `purge_history`, `set_retention`,
`changes_since`, `create_replication_profile`, `drop_replication_profile`,
`create_publication`, `drop_publication`, `create_subscription`,
`drop_subscription`, `alter_subscription`, `list_publications`,
`list_subscriptions`, `replication_status`, `application_schema`,
`start_backup`, `backup_status`, `cancel_backup`, `list_activity`,
`start_export`, `export_status`, `cancel_export`, `list_shape_stats`,
`reset_shape_stats`, `cancel_request`, `cancel_tx`, `cancel_cursor_admin`,
`call`, `for_each`, `batch`, `subscribe`, `unsubscribe`, `set`. These are the
routing keys, not a complete per-operation payload-field audit; target DTO
aliases/defaults and unknown-field behavior remain an explicit open question.
The snapshot documents the serializer exceptions at
`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:3398-3405`.
`CancelTx` is declaration index 89 (`0x59`), established by declaration order
in `batch_op.rs:54-242`, not by `op_kind.rs`. Its present named shape is
`{"cancel_tx":7}`. The snapshot records special cases at
`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:3398-3405`.

### QueryEntry and BatchRequest

`QueryEntry` derives Serialize+Deserialize and flattens `op: BatchOp`
(`crates/query/shamir-query-types/src/ops/batch/ops/query_entry.rs:38-42`), so
the current named shape merges the operation's named payload key(s) with
`return_result`, `after`, `when`, and `abort_on_skip` at one map level. For
example, a `CancelTx(7)` entry is `{"cancel_tx":7,"return_result":true}`;
`return_result` defaults true and is not skipped, `after` defaults empty and is
skipped empty, `when` defaults None and is skipped absent, and `abort_on_skip`
defaults false and is skipped false (`:44-73`). No alias attributes are
declared. Flatten makes the operation keys share a map with these keys; its
parent path is `BatchRequest.queries`
(`crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs:124-135`).

`BatchRequest.queries` is `TMap<String, QueryEntry>` with `capped_string_map`
(`crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs:124-135`):
aliases remain string keys; duplicate keys retain first position/last value;
raw entries including duplicates count toward the cap, and entry 1001 rejects
(`crates/query/shamir-query-types/src/ops/batch/req/options/decode_caps.rs:29-64`). Existing numeric-key failure and string-key
control are at
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_decode_tests.rs:795-845`:
flatten buffers entries, then BatchOp's `String` key read fails on integer.

### TransactionInfo and BatchResponse

`TransactionInfo` derives Serialize and implements Deserialize by decoding a
local derived named `Fields` struct, constructing the value, then validating
(`crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs:8-9,183-213`).
Its exact named keys in declaration order are `tx_id`, `status`, `reason`,
`abort_code`, `error`, `snapshot_version`, `commit_version`, `materialized`,
`visibility` (`:10-65`). Optional fields 2–6 and 8 skip serialization when
None; absent Option fields decode to None. `abort_code` and `materialized`
have explicit Deserialize defaults; `materialized` defaults true and always
serializes (`:23-64,67-69,187-199`). No aliases or `deny_unknown_fields` are
declared on `Fields`, so its derived named decoder ignores unknown keys. The
cross-field rules validate after construction (`:154-171,200-213`). The parent
is defaulted/omitted `BatchResponse.transaction`
(`crates/query/shamir-query-types/src/ops/batch/req/batch_response.rs:53-55`);
snapshot: `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:5858-5977`.

### InsertedRecord and WriteResult

`InsertedRecord` has handwritten Serialize and Deserialize
(`crates/query/shamir-query-types/src/ops/write/inserted_record.rs:17-24,28-85`);
there are no Serde aliases. It has no named `id` or `fields` wrapper: Serialize
emits sorted `QueryValue::Map` entries, injecting string `_id` when `id` is
Some; a non-map plus id emits `{_id, _value}`; no-id non-map emits the value
directly (`:31-75`). Deserialize reads a bare `QueryValue` and always sets
`id=None`; it does not extract `_id` (`:81-85`). `QueryValue=Value<String>` has
string dynamic map keys (`crates/foundation/shamir-types/src/types/value.rs:28,32-44,60-96`),
so record keys/data remain terminal. Parent/container paths are
`WriteResult.records` (`crates/query/shamir-query-types/src/ops/write/write_result.rs:7-19`)
and `QueryRecord::Inserted` (`crates/query/shamir-query-types/src/read/core/query_record.rs:31-35`);
snapshot: `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json:6247-6271`.

## 2. Proposed numeric grammar

These are proposals; current production uses named Serde identifiers. Structs,
external enum maps and strict unsigned-identifier/rejection rules follow
`docs/dev-artifacts/design/wire-keyword-dictionary.md:33-62,74-81,205-212,311-358`.

- Protocol structs are maps keyed by unsigned declaration-order field IDs,
  zero-based. Omitted fields leave gaps; structs are not positional arrays.
- Enums use a one-entry map `{variant_index: payload}` for payload variants;
  unit variants are bare unsigned IDs (the decoder may also accept
  `{variant_index: nil}`). BatchOp's current 93 variants are all newtype
  payload variants. Decode the selected BatchOp payload DTO directly from the
  stream, not via a whole-map QueryValue buffer.
- Identifier markers accept unsigned integer markers (positive fixint, uint8,
  uint16, uint32, uint64 within range). Reject string, bin, signed integer,
  float, and other non-unsigned identifiers as typed decode errors. Numeric-
  looking strings remain strings; no failure retries named mode.
- Structs reject invalid known value types, missing required fields and
  duplicate known IDs. Unknown IDs are ignored on permissive structs, not
  blanket-rejected. TransactionInfo's derived local `Fields` and QueryEntry
  have no `deny_unknown_fields`, so their unknown field IDs are ignored;
  `BatchRequest` explicitly has `deny_unknown_fields` at
  `crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs:51-53`,
  so its unknown numeric field IDs reject. Preserve TableRef's currently strict
  map semantics for unknown/duplicate keys. BatchOp requires one known variant
  ID and rejects empty/multi-entry, duplicate, unknown-ID, and invalid-payload
  maps. Positional struct arrays reject. Cross-field TransactionInfo
  invariants still reject. InsertedRecord delegates data to QueryValue: malformed
  QueryValue values or non-string record-map keys fail as value-type errors;
  user string keys are not rejected as protocol identifiers.
- Identifiers are contextual. `BatchRequest.queries` alias keys remain strings.
  `QueryValue` record data and values are terminal; their string keys (including
  `_id` and `_value`) are never converted to protocol indices.

| Type | Numeric grammar | Proposed implementation mode |
|---|---|---|
|| `TableRef` | tag 0 + default-repo table string; tag 1 + `[repo, table]`; proposed tag 2 + numeric map `{0:repo,1:table}`. Canonical output is tag 0 for `main`, else tag 1. | Explicit mode-aware pair. Numeric branch validates discriminator and payload types; if tag 2 is accepted, keep `repo` optional/default `main`, require `table`, and reject duplicate/unknown IDs. |
| `BatchOp` | 93 declared variants, each `{variant_index: typed_payload}`; direct payload decoding. | Explicit mode-aware handwritten pair and numeric dispatch; current `WireCodec` cannot derive this external-enum form as-is. |
| `QueryEntry` | Regular struct map: 0 op, 1 return_result, 2 after, 3 when, 4 abort_on_skip. The flattened BatchOp key set moves under field 0; no merged operation keys remain at QueryEntry level. | Explicit mode-aware pair; numeric helper uses ordinary `op`, named branch retains flatten. |
| `TransactionInfo` | Struct map IDs 0–8 in declaration order; omission keeps gaps. | Explicit mode-aware pair/helper preserving defaults and validation. |
| `InsertedRecord` | Terminal QueryValue/user-record value; no indexing of its data map. | Keep current custom pair unchanged; prove beneath numeric parent. |

TableRef tag 2 is a proposal, not an observed accepted numeric shape. Its
acceptance policy is open below.

### Hand-calculated MessagePack examples

These bytes are calculated by hand, not emitted by an encoder.

- The `BatchOp` example uses proposed declaration index 89 for `CancelTx`
  (`0x59`); its present named form is `{"cancel_tx":7}`. The current
  `op_kind.rs` lookup table is not declaration order, so its ordering is not
  the source of the numeric ID. The hand-calculated bytes are `81 59 07`.
- QueryEntry with that op, `return_result=true`, other options default/omitted:
  `82 00 81 59 07 01 c3`.
- `TableRef::with_repo("hot", "sessions")`, tag 1 and two-string array:
  `81 01 92 a3 68 6f 74 a8 73 65 73 73 69 6f 6e 73`.
- `TransactionInfo::aborted(7, "conflict")`, fields 0,1,2,7:
  `84 00 07 01 a7 61 62 6f 72 74 65 64 02 a8 63 6f 6e 66 6c 69 63 74 07 c3`.
- InsertedRecord with `id=None`, fields `{"name":"x","qty":1}` (sorted
  terminal data keys): `82 a4 6e 61 6d 65 a1 78 a3 71 74 79 01`.

### BatchOp and WireCodec decision

`WireCodec` derives mode-aware codecs for internally/adjacently tagged or
untagged enums (`crates/query/shamir-wire-derive/src/lib.rs:1-18`;
`crates/query/shamir-wire-derive/src/analyze.rs:59-70`). One-field newtype variants
are supported; direct recursion is rejected
(`crates/query/shamir-wire-derive/src/analyze.rs:83-105`), while docs warn
indirect recursion may recurse through Serde's TaggedSerializer
(`crates/query/shamir-wire-derive/src/lib.rs:1-5`). Deriving the existing BatchOp in place cannot retain its
named map-union and custom branches/dispatch (`batch_op.rs:263-385,388-665`). A
dedicated variant-per-op mirror is structurally conceivable but needs explicit
conversions and an indirect-recursion compiler oracle. This design chooses an
explicit mode-aware handwritten pair and declaration-index dispatch, not a
mirror derive. `op_kind.rs` remains the distinct named key lookup.

## 3. Dependency-first conversion rounds

These are CI-verifiable design units, not claims that changes are made.

### Round 1 — leaves (3 items): TableRef, TransactionInfo, InsertedRecord

**Expected source files:** implement the mode-aware pair in
`crates/query/shamir-query-types/src/ops/table_ref.rs` and the mode-aware helper
in `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`;
leave `crates/query/shamir-query-types/src/ops/write/inserted_record.rs`
unchanged (terminal type). Add `table_ref_tests.rs`,
`transaction_info_tests.rs`, and `inserted_record_tests.rs` under
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/`
and register them in
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/mod.rs`.
Update `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` and
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_4.txt`.

**Oracle:** named twin bytes/equality and hand-authored numeric bytes; TableRef
canonical default/nondefault plus every accepted form; TransactionInfo optional
presence/omission, defaults, invalid types/missing required values and all
validation invariants; InsertedRecord sorted keys, `_id`/`_value`, non-map
cases, and unindexed data keys.

### Round 2 — BatchOp payload dependencies (one or more batches, max 5 types each)

First trace every payload type/helper reached by the handwritten dispatch
(`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs:445-665`).
For each dependency not already numeric-capable or terminal, convert it in a
separate leaf batch of at most five types, touching its defining source file,
focused `wire/codec/tests/derive/converted/batch_side/` test module and its
registration, plus snapshot and `step_4.txt` bookkeeping. Dependency names and
exact files are not yet audited; this is a gated, explicitly unverified round,
not permission to put BatchOp before its payloads. Independent per-leaf oracle:
named twin bytes/equality, hand-authored numeric bytes and decode, and invalid
known-value/missing-field/unknown-ID controls according to that type's policy.

### Round 3 — BatchOp (1 item, after payload dependencies)

**Expected source and test files:** implement explicit mode-aware pair and
index dispatch in
`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs` (no separate
helper file planned); add
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/batch_op_tests.rs`
and register it in
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/mod.rs`;
extend
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_batchop_tests.rs`.
Update `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` and
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_4.txt`.

**Oracle:** all 93 declaration indices and payload dispatch; every variant has
numeric and named compatibility coverage including ApplicationSchema/Cancel*
specials; wrong ID/type, zero/multiple entries, duplicate and trailing bytes
reject; Update+Set named semantics are intentional. Numeric decode streams the
selected DTO without whole-map QueryValue buffering. Read/admin DTO dependencies
must be converted or explicitly terminal first. A mirror derive additionally
requires its indirect-recursion compiler oracle.

### Round 4 — QueryEntry and parent paths (1 item)

**Expected source and test files:** implement the pair/helper in
`crates/query/shamir-query-types/src/ops/batch/ops/query_entry.rs` and mode-route
`crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs` so its
`queries` field preserves string aliases and counts raw entries. Add
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/query_entry_tests.rs`
and register it in
`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/mod.rs`;
extend
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_decode_tests.rs`.
Update `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` and
`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_4.txt`.

**Oracle:** real `DbRequest::Execute -> BatchRequest.queries -> QueryEntry ->
BatchOp` numeric path (`crates/query/shamir-query-types/src/wire/db_message.rs:74-85`)
with regular op field and no flatten collision; alias keys remain strings; cap
counts raw duplicate entries before collapse; first-position/last-value
duplicate behavior remains; over-cap duplicate stream rejects. Named bytes stay
unchanged. Test response parent `BatchResponse.transaction -> TransactionInfo`
and terminal `WriteResult.records -> InsertedRecord` as well.

## 4. Open questions (unverified; next file to inspect named)

1. **TableRef numeric accepted forms / sequence surplus:** Should tag 2 be
   accepted or only tags 0/1, and should the numeric tag-1 array require exactly
   two elements? The current visitor reads two but does not explicitly check
   for more (`crates/query/shamir-query-types/src/ops/table_ref.rs:98-105`).
   Next inspect that visitor's existing oracle in
   `crates/query/shamir-query-types/src/ops/batch/tests/batch_types_tests/classification_tests.rs:154-`.
2. **BatchOp derive vs handwritten dispatch:** Can a 93-variant mirror preserve
   named behavior and compile through indirect recursive payloads? Next inspect
   `crates/query/shamir-wire-derive/src/analyze.rs:83-139`, the complete
   `crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs:52-243`
   payload graph, and require the mirror compiler oracle.
3. **Every variant ID and payload readiness:** Are all 93 declaration positions
   matched to their payload codec, including read/admin types? Next inspect
   `crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs:52-243,445-665`,
   `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_batchop_tests.rs`, and converted payload tests.
4. **Streaming aliases and cap:** Does raw entry counting still precede
   duplicate alias collapse with direct BatchOp streaming? Next inspect
   `crates/query/shamir-query-types/src/ops/batch/req/options/decode_caps.rs:47-64`,
   `crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs:124-135`, and
   `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_decode_tests.rs`.
5. **TransactionInfo helper compatibility:** Do unknown IDs, missing legacy
   optionals, `materialized=true`, and validation survive? Next inspect
   `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs:154-213`
   and its conversion tests.
6. **Terminal record nesting:** Does unchanged InsertedRecord preserve every
   QueryValue form beneath numeric WriteResult, including literal `_id` and
   `_value` keys? Next inspect
   `crates/query/shamir-query-types/src/ops/write/inserted_record.rs:28-85`,
   `crates/query/shamir-query-types/src/ops/write/write_result.rs:7-19`, and nested conversion tests.
7. **Production root mode selection:** The cited calls prove named paths, not
   a completed `is_wire_mode()` dispatch for these roots. Next inspect
   `crates/client/shamir-client/src/client/api/request.rs:542-562,680-684` and
   `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:563-575,837-841`.
8. **Per-operation payload keys, aliases, and defaults:** This document has not
   audited every dispatched payload's Serde aliases/defaults. Next inspect each
   target DTO and local helper implementation reached by
   `crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs:445-665`.


## 5. Amendments after the independent review (orchestrator)

These amendments replace the conflicting statements above.

1. **BatchOp and QueryEntry are one round.** `BatchOp::Batch` and `BatchOp::ForEach` reach
   `BatchRequest.queries`, which holds `QueryEntry`, which flattens `BatchOp`
   (`ops/batch/ops/batch_op.rs`, `ops/batch/req/batch_request.rs`). The cycle cannot be verified
   with `BatchOp` converted before `QueryEntry`. Rounds 3 and 4 of section 3 become one round
   (`BatchOp`, `QueryEntry`, the `queries` routing of `BatchRequest`), run after the leaves and
   after every payload dependency is converted or classified terminal. The numeric oracle through
   a real `DbRequest::Execute` belongs to step 6, which owns the roots; step 4 proves the batch
   path from `BatchRequest` downwards.
2. **`InsertedRecord` is a terminal classification, not an unchanged pending type.** A type that
   is neither pending in a shard nor converted nor classified fails the ledger
   (`ledger/wire_dictionary_ledger/core/status.rs`). Leaf round 1 therefore adds `InsertedRecord`
   to `TERMINALS` in that file (a one-line edit) and removes it from `shards/step_4.txt` in the
   same change, with the oracle named in section 3 (sorted keys, `_id`, `_value`, non-map
   cases, user keys never indexed).
3. **Nested duplicate-alias cap.** The guarantee on `capped_string_map` in section 1 covers the
   top-level `queries` map only. The named path counts nested duplicate aliases in `BatchOp`'s
   intermediate `QueryValue` buffer before they collapse (`ops/batch/req/options/decode_caps.rs`,
   `wire_preflight.rs`). The numeric path streams the selected payload and has no such buffer,
   so the BatchOp and QueryEntry round needs a nested oracle (a `Batch` inside a `Batch` with
   duplicate aliases over the cap) in addition to the top-level one.
4. **TableRef numeric form (decision for the leaf round, open to the owner).** The numeric
   grammar accepts tags 0 and 1 only (`{0: table}` for the `main` repository, `{1: [repo, table]}`
   otherwise); the array must have exactly two elements; the map form `{repo, table}` stays a
   named-path-only input. Tag 2 of section 2 is dropped: the numeric form is new and carries no
   compatibility burden, and fewer accepted forms mean fewer rejection cases to prove.
5. **Payload dependencies are derivable now.** The pending shards `step_3.txt`, `step_5.txt`
   and `step_7.txt` list every payload type that is not yet converted; round 2 of section 3 is
   the intersection of those lists with the payload types reached by `batch_op.rs:445-665`, to be
   computed from the source in the first step of that round, not guessed.

## 6. Amendments after the independent review of this document (orchestrator)

An independent read-only review verified the claims of section 1 and found the points below.
Where this section conflicts with sections 2 to 5, this section wins.

1. **Ledger proof.** The detector accepts an `is_wire_mode` implementation as proof of conversion
   only in files under `src/wire/` outside `wire/tests`, and a `WireCodec` derive only in the
   type's pinned definition file (`ledger/wire_dictionary_ledger/core/detector.rs`, around lines
   301 to 303). A hand-written mode-aware pair in `table_ref.rs` or `transaction_info.rs` would
   therefore stay "pending". The gate line gets one more round: a proof (a `WireCodec` derive, or an
   `is_wire_mode` implementation) in the type's pinned definition file counts, with a fixture and
   the half-conversion rule. Until that round is merged, no hand-written step 4 type is removed
   from `shards/step_4.txt`.
2. **BatchOp mechanism: extend the derive, not a hand-written 93-arm pair.** All 93 variants are
   newtype variants; the numeric arms of the derive already produce `{id: payload}` and decode with
   `next_value`. The blockers are the requirement of `tag` or `untagged` together with `remote` in
   `shamir-wire-derive/src/analyze.rs` and the generated remote named path in `src/lib.rs`. The
   derive gets a `#[wire_codec(named_with = "module_path")]` option whose named branch calls
   `module_path::serialize` and `module_path::deserialize` (the shape of serde's `with`), with no
   remote enum (brief 199, on the derive line). The hand-written `Serialize` and `Deserialize`
   bodies of `BatchOp` then move unchanged into such a module. `external_enum!` is rejected: its
   by-value mirror clones the whole operation on every encode and its ids are typed by hand.
   The conversion oracle is table driven: ids read from the `ops` array of the snapshot (pinned to
   declaration order), one sample per variant asserting the prefix `81 <id>`, the wire round trip
   and unchanged named bytes, an exhaustive `match` without a wildcard so a new variant fails to
   compile, about five variants with complete hand-derived bytes, and a ratcheted list of variants
   whose payload types are still pending in steps 3 and 5.
3. **Step ownership.** `BatchOp` is converted as soon as the derive option exists, with the
   blocked-variant list of item 2; step 4 converts no type of another step. `CancelRequestWire`,
   `CancelTxWire` and `CancelCursorAdminWire` are defined in `batch_op.rs` and used only by the
   named dispatch of `BatchOp`: they move from `shards/step_5.txt` to `shards/step_4.txt` (the
   orchestrator edits both shard files when the lines merge). Step 7 is not a dependency.
4. **TransactionInfo needs no codec code.** The local struct `Fields` has the same nine fields in
   the same order as the type; the struct name is ignored by the strict decoder and by rmp. The
   risk is a later reorder of two fields of the same type: the round adds a drift test (every field
   set to a distinct value, round trip, hand-derived bytes) and takes the conversion proof by the
   route of item 1, or switches the type to `try_from = "Fields"` so that it is a plain derive.
5. **TableRef (supersedes item 4 of section 5, an owner decision).** The numeric form is the same
   as the named form: a bare string for the `main` repository, otherwise a two-element array; no
   tags (a string and an array are different MessagePack types, so there is no retry by shape, and
   tags would add bytes to every table reference). The map form `{repo, table}` reads its keys as
   strings and would slip past the strict identifier decoder: it is rejected in wire mode by a
   check of `is_wire_mode()` in the map visitor. Surplus array elements are already rejected by
   rmp; the second half of open question 1 is closed.
6. **Error typing.** Identifiers are read through `deserialize_identifier` (serde's `u64`
   visitor accepts non-negative signed integers, which breaks the typed contract), the
   `EXTERNAL_ENUM_*` message constants are used, a second map entry is probed (rmp reports a length
   mismatch otherwise), and every converted type is run through the shared
   `typed_error_contract` table. Hooks that rewrap messages turn typed errors into untyped ones:
   the oracle goes through `wire_decode`, not through a hooked entry.
7. **Nested duplicate-alias cap (corrects item 3 of section 5).** The named path counts entries
   after duplicates collapsed in the intermediate map (`ops/batch/ops/batch_op.rs`, the insert near
   line 422, then `decode_caps.rs` near line 168); raw counting is the job of the named preflight.
   The numeric path streams every nested `BatchRequest` through `capped_string_map`, which counts
   raw entries (`decode_caps.rs:49-56`, `sub_batch_op.rs`, `for_each_op.rs`). The nested oracle
   stays; the string-keyed preflight cannot read numeric bodies and numeric bodies do not need it
   (a fact for step 6).
8. **QueryEntry.** With `flatten` the derive calls `deserialize_map`, not `deserialize_struct`,
   which skips the strict guard against positional arrays and buffers numeric keys as content.
   The numeric branch is a separate non-flatten helper with exactly the same `default` and
   `skip_serializing_if` attributes. Decision: unknown numeric field ids are rejected (the named
   path rejects stray keys through the selected payload's `deny_unknown_fields`, and no old numeric
   client exists).
9. **Layout.** `converted/batch_side/` has 2 entries now and the plan adds five test files: the
   rounds use subfolders. `wire_dictionary_decode_tests.rs` has 922 lines: new test code goes into a
   new file, not into it. `ops/batch/ops` and `ops/batch/req` are at 7 entries.
10. **Decisions recorded.** `InsertedRecord` stays terminal: the protocol-invented `_value` key
    stays a string on numeric replies. The production client and server call rmp directly
    (`client/api/request.rs`, `db_handler/handler/core.rs`), so no production path reaches the
    numeric form in step 4: the step 4 oracles call `wire_encode` and `wire_decode` at the
    `BatchRequest` root; the production switch belongs to step 6 and to #2029.
