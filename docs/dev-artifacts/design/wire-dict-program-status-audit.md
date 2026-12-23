# WIRE-DICT programme status audit (tasks #2027–#2031, #2061–#2063, #2072–#2073)

Status: read-only audit, 2026-12-02, branch `wire-dict-ledger-audit` (base `wire-dict-2-integ`, HEAD `f66a2837b`). Documentation only: no code, no build, no test was run. Every statement is OBSERVED (repository-relative path and line, test name, or CI-verified merge commit from `git log`) or INFERRED. Design documents that supersede earlier proposals are used as the ruling text; conflicts are resolved in favour of the newest committed document or the code on this branch.

Design documents read completely: `docs/dev-artifacts/design/wire-keyword-dictionary.md` (incl. parts G/H/I), `wire-dict-2-step-{3,4,5,6}-grammar.md`, `wire-dict-2-step-7-reply-dtos.md`, `wire-dict-2-operands-preflight.md`, `wire-dict-2-reply-boundary.md`, `wire-dict-2-reply-boundary-review.md`, `wire-dict-2-decode-points.md`, `wire-dict-4-ts-codec.md`, `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md`; plus the ledger code, shards, snapshot and the code each task names. The other-branch plan `wire-dict-4-ts-codec-c4b-plan.md` was NOT read (brief rule).

## 1. Summary table

| Task | Status | One-line reason | Evidence |
|---|---|---|---|
| #2027 WIRE-DICT-1 snapshot/audit | DONE | Snapshot, scanner and ledger tests exist and gate CI | OBSERVED `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` (238 types: 183 `verdict: "indexed"`, 55 `verdict: "named"`, grep counts); scanner/ledger under `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/` (ls) |
| #2028 WIRE-DICT-2 numeric encoding | PARTIAL | All wire-type categories converted; 10 step-7 reply DTOs still pending; step-8 close not run | OBSERVED shard dir has only `ledger/shards/step_7.txt` with 10 names (`shards/step_7.txt:1-10`); code conversions listed in §2 per task |
| #2029 WIRE-DICT-3 Rust clients/shell/napi send numeric | PARTIAL | Server mirrors numeric; Rust client opt-in (Named default) and REST token codec option exist; TS network paths and shell/napi remain named (shell/napi by standing decision); TokenWsOptions lacks a codec option | OBSERVED `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:564-571,840` (`decode_db_request`, `encode_reply`); `crates/client/shamir-client/src/client/api/request.rs:547-550,683-687`; `crates/client/shamir-client/src/client/session/token/options.rs:19-21,45-50,53-65`; `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md:149-156,282-327` |
| #2030 WIRE-DICT-4 TS codec | PARTIAL | Root slice + nested small types + external unit/struct enums landed (C1–C4a); full type-graph coverage and numeric network paths not started; C4b plan on another branch | OBSERVED `crates/client/shamir-client-ts/src/core/support/wire-dict/ids/ids.gen.ts` (per `WIRE_BODY_CODEC.md:93-96`); merge commits `5ef700034` (C1), `8c7a95462` (C2), `9aed8e19c` (C3), `6b4611eb4` (C4a) (git log) |
| #2031 WIRE-DICT-5 strictness/named removal | NOT STARTED | Named decode is still default everywhere; no removal, legacy fixture, live-suite dispatch or re-measure | OBSERVED `WIRE_BODY_CODEC.md:6` ("Numeric is opt-in today"), `:410-411` (removal is a later owner decision) |
| #2061 WIRE-DICT-2.2 closure of the types | PARTIAL | Main conversion categories landed (all shards except step_7 deleted); full per-type effective-id/type-graph snapshot and the 10 step-7 reply DTOs remain | OBSERVED `ledger/shards/` listing (only `step_7.txt`); `ledger/wire_dictionary_ledger/core/status.rs:3-50`; INFERRED from `docs/dev-artifacts/design/wire-dict-4-ts-codec.md:116,126-130` that the committed snapshot holds declarations, not per-type effective numeric forms |
| #2062 WIRE-DICT-2.3 operands and preflight | PARTIAL | Numeric limits preprocessor with duplicate-flood test and five-marker classification before the id-keyed INSERT landed (Rust + TS); operand-slot registry, numeric operand extension and server-side literal-only check on forged `records_idmsgpack` not implemented | OBSERVED `crates/query/shamir-query-types/src/wire/preflight/numeric_caps.rs`, `preflight/tests/numeric_caps_tests.rs:314-338`; `crates/client/shamir-client/src/interner_cache/ops.rs:414-429,509-533`; `crates/client/shamir-client-ts/src/core/client/client-internals.ts:695-722`, `core/support/interner-ops.ts:217-240`; commit `c87011508` (task #2081, in current-branch history) |
| #2063 WIRE-DICT-2.4 server codec and replies | PARTIAL | Root sniff, one `encode_reply`, cache key codec, subscription codec capture, mirroring at all three decode points landed; bodyless HTTP header not read by server; pushes outer envelopes still named | OBSERVED `core.rs:82,564-571,616,840`; `WIRE_BODY_CODEC.md:276-280,28-43`; merge commits `eb291d647` (R2), `898536176` (R1b), `fbb412d72`/`6eda4cc31`/`63c123834` (5a/b/c) |
| #2072 WIRE-DICT-2.2g typed reply DTOs | PARTIAL | 3 unit-enum + 3 receipt leaves classified via named-drift-proof fixtures (not a typed reply boundary); 10 shard names pending; `TypedReply` envelope not implemented; the six migration forms are preserved named/persisted forms, not wire conversions | OBSERVED `status.rs:18-50` (drift proofs), `shards/step_7.txt:1-10`, `wire/tests/wire_dictionary/step7_leaf_tests/` (ls) |
| #2073 WIRE-DICT-2.2h close (ratchet at zero, named-compat fixtures) | NOT STARTED | 10 pending identifiers remain; no named-compatibility fixture set for section-A consumers exists | OBSERVED `shards/step_7.txt`; INFERRED absence of a named-compat fixture file under `crates/query/shamir-query-types/src/wire/tests/` |

Counts: DONE 1, PARTIAL 7, NOT STARTED 2, BLOCKED 0 (blockers are per-part, §2).

## 2. Per-task acceptance parts

### #2027 WIRE-DICT-1 — snapshot and type audit

| Part | State | Evidence |
|---|---|---|
| Snapshot with value types, serde attrs, verdicts | DONE | OBSERVED `wire-dictionary.json` (238 entries; per-type `crate,path,kind,impl,verdict,serde,fields`; `WIRE_BODY_CODEC.md:68-70`) |
| Append-only / drift test in CI | DONE | OBSERVED `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/scan/wire_dictionary_scan_snapshot_tests.rs` (exists); ledger fixture tests `ledger/ledger_fixture_tests.rs:12-101` |
| Completeness from roots | DONE | OBSERVED `scan/wire_dictionary_scan_typegraph.rs` and `scan/parts/corpus_checks.rs` (exist; enforced by ledger `status.rs:198-213` requiring every named type to have a state) |
| Decode proofs of the integer form | DONE | OBSERVED `wire/tests/value_types/indexed_keys_tests.rs`, `strict_ids_tests.rs`, `wire_dictionary/wire_dictionary_decode_tests.rs` (all exist) |
| No wire change | DONE | OBSERVED snapshot task scope; the wire change belongs to later tasks |
Ledger guidance: none — task complete; close it in the ledger if not already closed. INFERRED: the orchestrator's ledger is external to the repo, so this instruction is directed at the ledger, not the repo.

### #2028 WIRE-DICT-2 — numeric encoding (server accepts both)

| Part | State | Missing / evidence |
|---|---|---|
| IndexedKeys adapter + StrictIds, once-only guard | DONE | OBSERVED `wire/codec/entry.rs` (`wire_encode`/`wire_decode` install guard+adapter), `codec/indexed_keys.rs`, `codec/strict_ids.rs`; adapter lint `ledger/wire_dictionary_ledger/core/adapter_lint.rs` |
| Effective-id snapshot / completeness graph | PARTIAL | `numeric_caps.rs::IdTable` pins only the declaration-position ids the numeric PREFLIGHT paths need (root/tag constants and the request-cap fields), snapshotted by `id_table_tests.rs` against `wire-dictionary.json` (`WIRE_BODY_CODEC.md:70-74`); `wire-dictionary.json` itself remains the declaration inventory and does NOT carry every effective numeric id/grammar (INFERRED from `docs/dev-artifacts/design/wire-dict-4-ts-codec.md:116,126-130`: the snapshot records source attrs, not effective ids; untagged/adjacent/flatten grammars were step outputs). Full per-type effective-id acceptance NOT DONE |
| Explicit forms: internal/adjacent/untagged/flatten/hand-written, `BatchOp`, bridge | DONE | OBSERVED conversions in source: `ops/batch/ops/batch_op.rs` (2 hits of `WireCodec`/`is_wire_mode`), `ops/batch/ops/query_entry.rs` (3), `read/filter/filter_enum.rs` (2), `read/filter/filter_value.rs` (4), `admin/types/db/schema_ops.rs` (7), `read/core/select.rs`, `read/clause/{limit.rs,temporal.rs,agg.rs}`, `admin/types/schema_migration/{protocol/admin_op.rs,model/operation.rs}`, `admin/access.rs`, `admin/activity/activity_row.rs`, `ops/table_ref.rs`, shape_stats and activity request files (rg counts); detector accepts derive or complete `is_wire_mode()` pair (`detector.rs` per step-5 doc `wire-dict-2-step-5-grammar.md:91`) |
| Typed DTOs instead of named `QueryValue` payloads | NOT DONE | 10 step-7 reply DTOs still pending (`shards/step_7.txt:1-10`); the typed boundary for protocol-owned replies riding `QueryValue` (`wire-keyword-dictionary.md:88-92`: `changes_since`, export receipts, migration plans, `replication_status`) is not implemented — no `TypedReply` in code (INFERRED from `read/core/query_record.rs` still 3 variants per `wire-dict-2-reply-boundary-review.md:25`); the six migration forms remain preserved named/persisted forms, not converted payloads (`wire-keyword-dictionary.md:218-231`; `wire-dict-2-step-7-reply-dtos.md:84,121`) |
| Numeric preflight with duplicate-flood test | DONE | OBSERVED `wire/preflight/numeric_caps.rs` + `preflight/tests/numeric_caps_tests.rs:314-338` ("1001 duplicate aliases refused: no dedup collapse may evade the cap"); wired into `decode_db_request` (`WIRE_BODY_CODEC.md:209-259`) |
| Codec sniff + mirrored replies + strict dispatch at 3 sites | DONE | OBSERVED `wire/preflight/root_sniff.rs`, `preflight/request_decode.rs`; native `handler/core.rs:564-571`, token WS and REST commits `6eda4cc31`, `63c123834` (git log); spec `WIRE_BODY_CODEC.md:98-157` |
| Per-message caches, pushes, replication | PARTIAL | OBSERVED delivery-cache codec key + subscription codec capture (commit `eb291d647`); pushes' outer envelopes stay named by ruling (`WIRE_BODY_CODEC.md:28-43`); the outer-push numeric switch is assigned to #2029 |
Missing deliverables (each with files / startable / blocker):
- The 10 pending DTO conversions. Files per `wire-dict-2-step-7-reply-dtos.md:140-144` and `wire-dict-2-reply-boundary.md:189-197`. Startable: export and changes-since families yes; migration family blocked on O2 (`in_doubt_reason`, owner); seed family blocked on O3 (owner).
- The typed `QueryValue` reply boundary (`TypedReply`/`ReplyProjection` or equivalent). Files: `crates/query/shamir-query-types/src/read/core/query_record.rs`, `read/core/query_result.rs`, producers/readers per reply-boundary §5. Startable as code only after O1 is ratified; INFERRED the carrier prep itself is not started (no `TypedReply` symbol in the tree).
- Full per-type effective-id snapshot if the acceptance is read as requiring it (`wire-keyword-dictionary.md:39-42` codec contract). Files: snapshot + scanner. Startable now; no owner blocker, but its scope (which forms beyond preflight ids) is INFERRED unsettled.
- The six migration/persisted forms stay preserved named; converting them is #2072 work, not a #2028 gap by itself (INFERRED from the parent boundary table `wire-keyword-dictionary.md:88-92`, which requires typed DTOs for the reply surface only).
Ledger guidance (INFERRED interpretation, not a repo fact): #2028 must stay open; it is NOT done.

### #2029 WIRE-DICT-3 — Rust clients, shell, napi send numeric

| Part | State | Evidence |
|---|---|---|
| Server answers numeric + mirrors on every entry point | DONE | OBSERVED `WIRE_BODY_CODEC.md:121-157,158-184` (native/token-WS/REST behaviour, pinned by `codec_dispatch_tests.rs`) |
| Rust client sends numeric, explicit opt-in | DONE (opt-in) | OBSERVED commit `cd40cd702`; `crates/client/shamir-client/src/client/api/request.rs:547-550` (`encode_request_into` with per-request `body_codec`, Named byte-identical path) and `:683-687` (`decode_db_response` sniffs the reply, one decoder, no fallback); `WIRE_BODY_CODEC.md:282-296` (`with_body_codec` entry points; `TokenWsOptions` has NO codec option, `token/options.rs:53-65`; REST `TokenHttpOptions.with_body_codec` and the `x-shamir-body-codec: numeric` advertisement at `token/options.rs:19-21,45-50`) |
| Shell and napi stay named | DONE (standing decision) | OBSERVED brief line 13 ("Standing decision: napi and the shell stay named") and `WIRE_BODY_CODEC.md` scope; napi FFI named (`wire-dict-4-ts-codec.md:204-211`) |
| Protocol specification | DONE (draft state) | OBSERVED `WIRE_BODY_CODEC.md` (committed, review-fixed per commit `7c8d548a3`); guide update is not observed — INFERRED not yet written |
| TS network paths stay named | DONE (observation) | OBSERVED `crates/client/shamir-client-ts/src/core/client/client.ts:316,328,349` (`decode(frame.res)`, `dbResponse.kind`, `frame.push`) and `src/core/protocol/token/{http.ts,ws.ts}` via `framing.ts` (`WIRE_BODY_CODEC.md:153-156,379-381`) |
| Numeric e2e legs | DONE on this branch (verified) | OBSERVED commit `e056cb474` "numeric body-codec legs over native TCP/WS, token REST and token WS with named controls (task #2090)", merged by `8f27ea1e8` (Merge branch 'wire-dict-5-e2e-numeric' into wire-dict-2-integ); verified from git history only: `git show 8f27ea1e8` shows it is a merge commit whose parents include `e056cb474`, and `git log` shows that merge commit on this branch's HEAD history. |
Missing: `TokenWsOptions.with_body_codec` parity — OBSERVED `TokenWsOptions` struct has no codec field (`token/options.rs:53-65`). Files: `crates/client/shamir-client/src/client/session/token/options.rs` + the token-WS transport. Startable now; no owner blocker. Nothing to close for shell/napi (standing decision, brief line 13). Ledger: keep open until spec/guide completion and the token-WS option land; or re-describe the remaining acceptance as "token-WS client option + TS network paths", since shell/napi are decided (INFERRED reading of the ledger wording).

### #2030 WIRE-DICT-4 — TypeScript codec

| Part | State | Evidence |
|---|---|---|
| Generated dictionary + type graph tables | DONE (slice) | OBSERVED `crates/client/shamir-client-ts/src/core/support/wire-dict/ids/ids.gen.ts` with `DB_REQUEST_PAYLOAD_FIELDS`/`DB_RESPONSE_PAYLOAD_FIELDS` and drift test `ids/__tests__/ids-drift.test.ts` (`WIRE_BODY_CODEC.md:90-96`) |
| Root codec slice | DONE (slice) | OBSERVED `src/core/support/wire-dict/root/` unit variants of both roots + 8+9 payload variants; unsupported variants raise `UnsupportedRootVariantError` (`WIRE_BODY_CODEC.md:299-327`) |
| Externally tagged enums in TS | DONE (C4a) | OBSERVED commit `6b4611eb4` (VisibilityWait/State, GroupRef, ListOp, three visibility root variants) |
| Full type-graph coverage | NOT DONE | OBSERVED `WIRE_BODY_CODEC.md:372-384` ("not full TypeScript coverage"); TS network paths still call named `encode`/`decode` — OBSERVED `src/core/client/client.ts:316,328,349` (`decode(frame.res)`, `dbResponse.kind`, `frame.push`), `src/core/protocol/token/http.ts:112-143` and `token/ws.ts:27-44` (per `WIRE_BODY_CODEC.md:153-156,379-381`) |
| `execute`/`batch`/nested Filter/QueryEntry TS support | NOT DONE | OBSERVED `execute` listed among unsupported payload variants (`WIRE_BODY_CODEC.md:314-317`) |
| Byte-for-byte parity with Rust | DONE for the C1–C4a SLICE ONLY; NOT for the full graph | OBSERVED shared vectors `wire/tests/wire_dictionary/vectors/numeric_vectors.json` + `vector_tests.rs`; C1 commit `5ef700034` "pinned to the Rust vectors"; C4a commit `6b4611eb4` (external unit/struct enums). INFERRED: parity beyond the slice's covered types is not established by any committed artifact |
| C4b planning | EXTERNAL, NOT READ | OBSERVED brief line 14: the remaining plan lives in `wire-dict-4-ts-codec-c4b-plan.md` on another branch and was explicitly not read for this audit; no claim is made that a ready plan exists on this branch |
Missing: C4b execution (full graph, parity vectors for Filter/BatchOp/step-7 DTOs) and switching the TS network send/receive paths to numeric. Files: `src/core/protocol/{http.ts,ws.ts,framing.ts}`, `src/core/client/client.ts` (per `wire-dict-4-ts-codec.md:96`). Startable: the C4b executor work only once its branch plan is read in a round that is allowed to; this audit makes no claim about its state. Blocking owner inputs: O1 id table for typed replies, O8 operand extension allocation (§4). Ledger: keep open.

### #2031 WIRE-DICT-5 — strictness (last step)

Every part NOT DONE:
- Named decoder removal: named remains the default and accepted form everywhere (OBSERVED `WIRE_BODY_CODEC.md:6,282-298,410-411`).
- Old-protocol client fixture proving legacy outcomes: absent (INFERRED from §10 of `WIRE_BODY_CODEC.md` and absence in `crates/devtools/shamir-e2e/tests/` naming; the decode-points design lists the legacy-probe e2e rows as [future], `wire-dict-2-decode-points.md:152-162`).
- Current-client nested-named-keyword and named-reply tests: absent (INFERRED; not found in repo search).
- Live TS and napi suites run by dispatch with recorded runs: the nightly lanes exist (`ts-e2e-nightly.yml` per `wire-dict-4-ts-codec.md:199`) but no dispatch-run record for the flip exists (INFERRED).
- Guide + spec update and re-measure of #2026: spec partially exists; re-measure absent (INFERRED; no numeric bench comparison found).
Blocker: everything else (#2028 remainder, #2029/#2030 client migration). Not startable now except the legacy-fixture authoring, which can start (tests only). Files: three decode/dispatch sites, `WIRE_BODY_CODEC.md`, guide docs, e2e matrix.

### #2061 WIRE-DICT-2.2 — closure of the types

| Part | State | Evidence |
|---|---|---|
| Effective snapshot of numbers + completeness check | PARTIAL | Only the preflight-path subset of effective ids is pinned (`numeric_caps.rs::IdTable` + `preflight/tests/id_table_tests.rs`, `WIRE_BODY_CODEC.md:70-74`); the full per-type effective-id/type-graph form set is NOT in the committed snapshot (INFERRED from `wire-dict-4-ts-codec.md:116,126-130`) |
| Explicit forms for every category | DONE | OBSERVED per-category converted test tree `wire/codec/tests/derive/converted/{admin_side,batch_side,ddl_side,read_side,roots_side}/` (ls) covering internal/adjacent tag, untagged (`num_dto_tests.rs`, `fn_call_tests.rs`, `aggregate_field_tests.rs`, …), flatten/field-rule (`ddl_side/field_rule_tests.rs`), BatchOp (`batch_side/batch_op_tests.rs`), roots (`roots_side/`) |
| Typed DTOs instead of named QueryValue payloads | NOT DONE (10 of 16) | OBSERVED `shards/step_7.txt:1-10` |
Ledger: #2061 re-describe as "category closure DONE; remaining = full effective-id/type-graph snapshot (if required by acceptance) + step-7 reply DTOs under #2072" (INFERRED guidance, not a repo fact).

### #2062 WIRE-DICT-2.3 — operands and preflight

| Part | State | Evidence |
|---|---|---|
| Numeric limits preprocessor + avalanche-of-duplicate-keys test | DONE | OBSERVED `wire/preflight/{numeric_caps.rs,raw_cursor.rs}` and `numeric_caps_tests.rs` (boundary flood: 1000 accept / 1001 refuse before value read, `:314-338`; nested batch cases; record-data negative control); wired in `decode_db_request` (`request_decode.rs`; `WIRE_BODY_CODEC.md:209-243`) |
| Classification before the id-keyed INSERT (five markers) | DONE | OBSERVED Rust `crates/client/shamir-client/src/interner_cache/ops.rs:414-429` (marker rows stay on `values`) and `ops.rs:509-533` (`OPERAND_MARKERS = ["$fn","$param","$query","$cond","$expr"]`, recursive `qv_has_operand_marker`); TS `crates/client/shamir-client-ts/src/core/client/client-internals.ts:695-722` and `core/support/interner-ops.ts:217-240` (identical `OPERAND_MARKERS`, recursive check); CI-confirmed by commit `c87011508` "INSERT rows with any executable operand marker stay on values; marker tests fixed (task #2081)" in current-branch history (`git log --oneline -1 c87011508`) |
| Operand slot registry (source-scanned classification gate) | NOT DONE | OBSERVED only as design: `wire-dict-2-operands-preflight.md:9-23` (registry table + gate proposals); no registry source module exists under `crates/query/shamir-query-types/src/wire/` (INFERRED from the `preflight/` listing, which has no operand-classification file) |
| Numeric operand nodes (MessagePack extension grammar) | NOT DONE | OBSERVED `wire-dict-4-ts-codec.md:178` ("Current msgpack usage has NO extension support"); owner question O9 open |
| Server-side literal-only validation of forged `records_idmsgpack` | NOT DONE | OBSERVED `crates/engine/shamir-engine-table/src/write/insert.rs:349-360,395-434`: the id-keyed branch validates resolvable interner keys and stages the original bytes verbatim, without a marker walk; proposal at `wire-dict-2-operands-preflight.md:106` |
Missing: registry gate + per-slot grammar + protocol operand extension + the server-side literal-only check (the per-marker SDK classification itself is done, above). Files per the operands doc §4 round 0/3 (`wire_dictionary_scan_*`, `wire_preflight.rs` family, `insert.rs`, client internals). The registry scanner work is startable now; the per-slot grammar and extension allocation are owner-blocked (O8).

### #2063 WIRE-DICT-2.4 — server codec and replies

| Part | State | Evidence |
|---|---|---|
| Root grammar + sniff | DONE | OBSERVED `wire/preflight/root_sniff.rs`; spec §§2-3; roots converted (`db_message.rs:60-62,423-425`) |
| One `encode_reply` with the request's codec | DONE | OBSERVED `wire/preflight/reply/encode.rs`; all native reply/stash sites use it (`handler/core.rs:571,616,840`) |
| Delivery cache split + subscription codec capture | DONE | OBSERVED `crates/server/shamir-server/src/engine/subscriptions/cache/deliver_cache.rs:17-30` (key carries `codec_discriminant`, CacheKey 6-tuple), `:52-68,75-111` (get/insert with codec); `core/bridge.rs:373-416` (codec consulted pre-fetch); commit `eb291d647` "codec in the delivery cache key, captured subscription codec, codec-stamped response stash, still Named on the wire (task #2063, reply round R2)" in current-branch history |
| Push data payload producers accept the codec | DONE | OBSERVED `WIRE_BODY_CODEC.md:37-43` (`make_event_data`/`make_keys_data` take `codec: BodyCodec`, encode via `encode_reply(&payload, codec)`) |
| Reply mirroring | DONE | OBSERVED `WIRE_BODY_CODEC.md:121-157` and per-site commits `fbb412d72`, `6eda4cc31`, `63c123834` |
| Outer push envelope stays named | DONE (ruling as implemented) | OBSERVED `WIRE_BODY_CODEC.md:28-35` (`PushEnvelope` encoded with `BodyCodec::Named` in `push.rs`, outside the body selector); commit `eb291d647` message "still Named on the wire"; the numeric outer-push switch belongs to #2029 |
| Replication | DONE | OBSERVED `wire/repl.rs:32-35,105-108` (`WireCodec` + remote) with numeric codec tests `wire/tests/repl_tests.rs:43-244`; the nested event/seed blobs keep their own named/versioned encoder (`WIRE_BODY_CODEC.md` scope; `wire-keyword-dictionary.md:92`) |
| HTTP selector for bodyless requests | NOT DONE (server side) | OBSERVED `wire/preflight/reply/encode.rs:71-80`: "Nothing reads the header yet: it is wired into request handling in a later round"; `WIRE_BODY_CODEC.md:276-280`; the client already sends it on REST numeric (`WIRE_BODY_CODEC.md:270-275`) |
Ledger: keep open until the selector wiring and numeric outer push envelopes land.

### #2072 WIRE-DICT-2.2g — typed reply DTOs

| Part | State | Evidence |
|---|---|---|
| Six preserved migration forms (`SchemaMigrationAppliedEntry`, `SchemaMigrationApplyResult`, `SchemaMigrationInFlight`, `SchemaMigrationPlanResult`, `SchemaMigrationPlannedOperation`, `SchemaMigrationStatusResult`) | NOT DONE as wire conversions | OBSERVED `wire-keyword-dictionary.md:218-231`: they are standalone named boundary payloads counted as named entries; OBSERVED `wire-dict-2-step-7-reply-dtos.md:84,121`: the persisted writer stores `JournalEvent`, and the traced plan/status producers emit manual QueryValue projections — these six names remain pending in `shards/step_7.txt:1-10`; they are preserved NAMED/persisted forms today, not converted leaves (INFERRED count framing from the same citations) |
| Three export receipt + `TransactionInfo` drift proofs | DONE as classification only | OBSERVED `status.rs:18-50`: plain-struct proofs `TransactionInfo` (a step-4 type, NOT a step-7 reply boundary), `ExportStartReceipt`, `ExportStatusReceipt`, `ExportCancelReceipt`; plain-unit-enum proofs `ExportPhase`, `ExportFailure`, `ChangeOpKind`; fixture files under `wire/tests/wire_dictionary/step7_leaf_tests/` (ls). These prove named-drift safety of the declaration, NOT a typed reply boundary or a completed QueryValue producer→reader numeric conversion (INFERRED from the proof-test scope) |
| 10 shard names converted | NOT DONE | OBSERVED `shards/step_7.txt:1-10`: `SeedRepositoryStatus`, `ChangesSinceResponse`, `ChangesSinceEvent`, `ChangesSinceRecordChange`, `SchemaMigrationApplyResult`, `SchemaMigrationPlannedOperation`, `SchemaMigrationPlanResult`, `SchemaMigrationInFlight`, `SchemaMigrationAppliedEntry`, `SchemaMigrationStatusResult` |
| One type per commit with producer+reader trace | DONE for the classified leaves' drift fixtures only; NOT DONE as the typed conversion trace | OBSERVED leaf test files exist; the per-family typed conversion plan (one commit per type with its trace) is `wire-dict-2-reply-boundary.md:189-197` rounds R3-R6 and is unexecuted (INFERRED from the pending shard) |
| Typed envelope (`TypedReply` boundary) | NOT DONE | OBSERVED review items 1 and 3 (`wire-dict-2-reply-boundary-review.md:20,29`); O1 still needs owner ratification (`:14`, "Needs the owner before the wire contract is frozen") |
Missing per family (from the review, OBSERVED citations): export family blocked only on O1 ratification + R3 order (export refused in TxExecute, review item 12); changes-since needs high-u64 source-construction controls (review item 13); migration family blocked on O3 `in_doubt_reason` and checksum normalization (review item 8); seed family is an ownership gate, not a conversion (review item 9; orchestrator default: reserve reply-id 3, `:8`). Startable now: export family after O1; changes-since now. Ledger: #2072 stays open.

### #2073 WIRE-DICT-2.2h — close

| Part | State | Evidence |
|---|---|---|
| Ratchet at zero pending identifiers/hooks | NOT DONE | OBSERVED 10 pending names (`shards/step_7.txt`) |
| Named-compatibility fixtures for section-A consumers | NOT DONE | INFERRED absence; design target at `wire-keyword-dictionary.md:344` (step 8) and `wire-dict-2-step-7-reply-dtos.md:299` |
Ledger: #2073 not startable as a close; its fixtures can be authored incrementally. Blocker: #2072 completion.

**Reply contract decisions (release policy):**
- O1 is decided: typed replies use the existing result-record slot with pinned IDs; the designated protocol slots require typed replies, while generic slots retain ordinary user data.
- O2 is decided: preserve `in_doubt_reason` in the first numeric status contract; do not ship a dropped-field intermediate form.
- O3 is decided: reserve reply ID 3; neither emit nor accept `SeedRepositoryStatus` until the real live status envelope and row shape have an agreed typed contract.
- Implementation facts stay distinct from policy: step-7 conversions and the typed carrier remain pending in the audit's implementation inventory; this ruling is not evidence they shipped.

## 3. Ledger state (read from this branch's ledger code and shards)

| Measure | Value | Evidence |
|---|---|---|
| Snapshot entries | 238 | OBSERVED grep: 183 `"verdict": "indexed"`, 55 `"verdict": "named"` |
| Pending | 10, all in `shards/step_7.txt` (step 7) | OBSERVED `shards/step_7.txt:1-10`; `shards/` dir contains only that file; empty/absent shards deleted after conversion (`wire-dict-2-step-3-grammar.md:248-250` amendment 4) |
| Pending by category | 1 replication-status DTO, 3 changes-since, 6 schema-migration | OBSERVED shard contents |
| Classified terminals | 5: `QueryValue`, `RecordId`, `QueryRecord`, `InsertedRecord`, `SecretString` | OBSERVED `status.rs:3-9` |
| Classified named-only helpers | 4: `CancelRequestWire`, `CancelTxWire`, `CancelCursorAdminWire` (→BatchOp), `FieldRuleWire` (→FieldRuleDto) | OBSERVED `status.rs:11-16` |
| Classified drift-proof entries | 7 total: 4 plain-struct proofs (`TransactionInfo`, `ExportStartReceipt`, `ExportStatusReceipt`, `ExportCancelReceipt`) + 3 plain-unit-enum proofs (`ExportPhase`, `ExportFailure`, `ChangeOpKind`) | OBSERVED `status.rs:18-50`. Not all 7 are step-7 types: `TransactionInfo` is a step-4 batch type (INFERRED from `wire-dict-2-step-4-grammar.md` round 1 and the step-7 doc scope); the other six are step-7 leaves (INFERRED from their step-7 shard-family membership) |
| Converted named types | 29 (INFERRED arithmetic: 55 − 10 pending − 5 terminals − 4 helpers − 7 drift proofs) | INFERRED from the counts above; the detector computes this at test time |
| Named roots converted | `DbRequest`, `DbResponse` (`db_message.rs:60-62,423-425`), `ReplRequest`, `ReplResponse` (`repl.rs:32-35,105-108`) | OBSERVED |

What the ledger tests enforce (OBSERVED, test names): three-way pending/converted/classified state with stale-pending rejection (`status.rs:101-121,215-236`; fixture `ledger_fixture_tests.rs:50`); duplicate and cross-shard duplicate rejection (`ledger_fixture_tests.rs:20-31`); every named snapshot type must have a state, every ledger entry must be a named snapshot type (`status.rs:198-213`); classified terminals/helpers must be named snapshot types (`status.rs:105-166`); detector accepts `WireCodec` derive in the pinned definition file or a complete `is_wire_mode()` pair, rejecting half pairs (`ledger_fixture_tests.rs:81-102`); moved definitions must report the exact snapshot pin to update (`pin_fixture_tests.rs:6,25`); adapter lint rejects `IndexedKeys`/`StrictIds` constructors outside codec source (`adapter_lint.rs`); round11–15 fixture tests gate the current mechanics (`round11_fixture_tests.rs` … `round15_fixture_tests.rs`, ls). Hooks inventory: `ledger/hooks.txt`, 89 lines (OBSERVED wc).

## 4. Decisions and open questions

Resolved decisions (do NOT re-ask):
- Mode vs mirrors, and the generator mechanism: proc-macro derive `shamir-wire-derive` with `remote="Self"` / `named_with` is merged and in use (OBSERVED `repl.rs:32-35`, `db_message.rs:60-62`; `wire-keyword-dictionary.md:356`).
- Root unit-variant grammar: bare id canonical, `{id: nil}` decodable-but-never-written (OBSERVED `WIRE_BODY_CODEC.md:63-66,351-352`, vector `dbrequest-ping-nil-form`). Resolves step-6 Q1.
- O2-old (deliver-cache codec key): RESOLVED BY CODE — the key carries a `codec_discriminant` component and both constructors use it (OBSERVED `deliver_cache.rs:17-30,52-68,75-111`; commit `eb291d647`). Not an open owner question.
- TS id/codec artifact HOME and drift test: RESOLVED BY CODE — committed generated tables at `crates/client/shamir-client-ts/src/core/support/wire-dict/ids/ids.gen.ts` (plus `nested.gen.ts`), generator `ids/generate-ids.ts`, drift test `ids/__tests__/ids-drift.test.ts` (OBSERVED ls; `WIRE_BODY_CODEC.md:90-96`). Not open.
- Push outer-envelope named during rollout: orchestrator default, implemented as such (OBSERVED `wire-dict-2-reply-boundary-review.md:9` decision 3; `WIRE_BODY_CODEC.md:28-35`; commit `eb291d647` "still Named on the wire"). Resolved as a default; revisit only if a numeric subscriber must read outer frames.
- STANDING decision: napi and the shell stay named (OBSERVED brief line 13).

## 4.1 Resolved release dispositions

These policy decisions are settled; related coding and verification remain owned by their implementation tasks:
- Typed replies use the result-record slot with pinned IDs; require the typed envelope at designated protocol slots, while preserving generic user data.
- Preserve `in_doubt_reason` in the initial numeric status contract; do not ship a dropped-field intermediate form.
- Reserve reply ID 3. Do not treat `SeedRepositoryStatus` as the live status DTO until a typed producer/reader contract is selected; that contract remains implementation work.
- Keep string-valued DSL exceptions narrow, limited to the enumerated fields.
- A complete HTTP body selects its own codec; only bodyless HTTP requests use the request-scoped selector. Exact refusal/error cases remain implementation details.
- Keep generated TypeScript tables checked in with drift checks and explicit push roots.
- Use fixed snapshot-tracked operand allocation, per-slot grammar, and literal-only id rows; do not reject arbitrary user keys globally.
- Use a hard TypeScript cutover only after parity and rollout gates; accept safe integers as `number`, require `bigint` above `Number.MAX_SAFE_INTEGER`.
- Keep named compatibility until Rust/TypeScript parity, consumer rollout, and the legacy probe are green; no permanent second codec or unconditional flip. Cutover mechanics remain implementation work.


|---|---|---|---|

## Historical implementation notes

The release-policy decisions above are settled. Historical implementation findings below describe the state recorded in the 2026-12-02 audit only; current implementation status remains with #416.


|
| Previous audit item | Recorded implementation finding | Settled release disposition |
|---|---|---|






## Historical audit notes (recorded on 2026-12-02; not current release decisions)

The release-policy dispositions are in §4.1. Prior implementation status is preserved here only as historical context, not as a current-progress assertion.


- Revision 2 (2026-12-02) corrected: #2062 five-marker classification is implemented (commit `c87011508`, verified in current-branch history); the effective-id snapshot claim narrowed to the preflight subset; #2063 cache/subscription-codec rows re-evidenced from current source; #2072 drift-proof framing and the migration-forms treatment corrected; owner-question list split into resolved-by-code/default vs open; critical path rebuilt without a pre-existing typed carrier.
- Commit `e056cb474` (numeric e2e legs, task #2090) is an ancestor of this branch's HEAD: OBSERVED `git merge-base --is-ancestor e056cb474 HEAD` succeeds, merged by `8f27ea1e8`.
- Owner-question numbering in §4 is local to this audit (O1–O11); match questions to earlier owner messages by their text, not by number.
- No build, test or project code was run for this audit; nothing here is CI-verified beyond what committed git history and committed test files prove exists on this branch.
- "DONE" for a part means the deliverable exists in code/tests/docs on this branch, not that any CI run was observed by this session.
- The step-6 design doc (`wire-dict-2-step-6-roots.md:11,148`) says the DB roots and Repl frames are NOT yet converted; that statement is superseded by this branch's code (`db_message.rs:60-62,423-425`; `repl.rs:32-35`) — the conversion landed after that document was written.
- The step-7 doc's "16 pending" and the reply-boundary "10 of 16" counts are reconciled: 6 names became Classified via drift-proof routes (4 plain-struct proofs including the step-4 type `TransactionInfo`, plus 3 plain-unit-enum proofs — see §3), 10 remain Pending. The drift-proof fixtures are declaration/named-drift oracles, not typed reply-boundary conversions (INFERRED).
