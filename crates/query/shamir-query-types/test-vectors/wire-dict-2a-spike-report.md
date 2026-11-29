# WIRE-DICT-2a (#2049) round-3 report

## Ordered status

| Item | Result and evidence |
|---|---|
| 1. Exact adapter bytes | **Authored; formatter and clippy gates reported exit 0.** `wire_dict_spike.rs` asserts the production adapter serialization against the exact Execute bytes in `wire-dict-spike.json` (325 bytes; `idx_events_status` is the 17-byte string marker `b1`, not `b0`) and response bytes `8200a56261746368018400c0018002900400` (18 bytes). These are source-traced adapter bytes, not production codec bytes. Expected decoder missing op/kind failures remain; these production probes have no round-trip equality. |
| 2. Ambiguity oracles | **Authored; formatter and clippy gates reported exit 0.** `wire_dict_ambiguity.rs` covers the adapter collision and the distinct direct/nested operator behaviors described below. |
| 3. Macro model | **Authored; formatter and clippy gates reported exit 0 after the last Rust edit.** `internally_tagged_wire_probe!` generates source and indexed external-wire enums from one declaration. This is a small wire-only model, not a production `ListOp` mirror. |

The item-1 and item-2 formatter/clippy outputs reported exit 0. After the final Rust edit, item-3 `cargo fmt -p shamir-query-types` reported exit 0 with no output; clippy reported exit 0 (`Finished dev profile 16.55s`). Exact prescribed wrappers:

- `bash /d/system_artefact/orch/cg.sh env CARGO_BUILD_JOBS=1 RUSTC_WRAPPER= wnice -p idle -c 50 -t 8 -m 50 -- cargo fmt -p shamir-query-types`
- `bash /d/system_artefact/orch/cg.sh env RUSTC_WRAPPER= wnice -p idle -c 50 -t 8 -m 50 -- cargo clippy -p shamir-query-types --all-targets -j 1 -- -D warnings`

These are local static gates, not behavioral test verification. User-reported CI for committed head `983b9907f` on Ubuntu/Windows/macOS covered the old error-expectation probes and value-9 correction only—not the newly added exact-byte assertions or item-2/item-3 tests. A worker ran `scripts/test.sh -p shamir-query-types -- wire_dict_ambiguity` and claimed two tests passed; the orchestrator rejected that policy-violating run as evidence and did not rerun it. **There is no verified CI/test pass for the current new bytes, item-2 or item-3 tests.** No local tests are claimed as passed.

## Mechanisms and cost

- **A — three test-only forms:** the ResourceRef explicit form, recursive FilterValue form, and macro model. For `ResourceRef`, Database and Function produce the same adapter bytes; the test-only MessagePack explicit representation distinguishes them with one-entry map indices 0 and 3 and `rmp-Serde` roundtrips. This is an adapter ambiguity, not a production codec change.
- FilterValue declaration IDs are Int=2, String=5, FnCall=9, Expr=10; Complex FnCall variant index=1; Add index=0. Direct production `try_from_query_value` `$expr` accepts string and integer operators. Nested `$fn` via untagged FnCall Content replay accepts a string operator but rejects an integer operator. The explicit MessagePack numeric mirror roundtrips and rejects the legacy string-key marker. These are distinct mechanisms; there is no blanket claim that all op strings work or fail.
- `internally_tagged_wire_probe!` in `wire_dict_ambiguity.rs:385+` generates an internally tagged source enum and indexed external wire enum in one invocation/declaration. Source serialization keeps the `op` tag and snake-case name; wire units are bare `[0]`, payloads are one-entry maps `{1: payload}`. The test asserts prefix `[0x81, 1]`, uses a test-only strict one-entry decoder, and roundtrips. It does not model production `ListOp`.
- Current-source local line counts reported for test-only files: `wire_dict_spike.rs` 987, `wire_dict_strict_decode.rs` 448, `wire_dict_ambiguity.rs` 518; total 1953. These are not production LOC or a measured implementation-effort comparison. No production LOC/attributes/effort or numeric TypeScript parity was measured. B has no implementation, same-oracle comparison, or measured B/production costs; it remains unchosen and unmeasured.

## Inventory and design corrections

Inventory from design §3.4 (counts are not unique; `FilterValue` appears twice):

- Internal (13): DbRequest, DbResponse, ReplRequest, ReplResponse, ActivityRow, ListOp, VisibilityState, VisibilityWait, Temporal, Pagination, SelectItem, SelectExpr, Filter.
- Adjacent (2): SchemaMigrationAdminOp, SchemaMigrationOp.
- Untagged (7): ResourceRef, GroupRef, FnCall, SelectExprValue, AggregateField, NumDto, FilterValue.
- Flatten (2 sites): QueryEntry.op, FieldRuleDto.constraints.
- Handwritten (12): BatchOp, TableRef, QueryRecord, FilterValue, InsertedRecord, TransactionInfo, ListActivityReq, ListShapeStatsReq, ResetShapeStatsReq, RecordId, SecretString, QueryValue.

The design's total of 51 is stated, not independently recomputed or verified. Evidence-backed corrections: value-9 source-map bytes are `810009`, distinct from the value-7 fixture `810007`; user-reported CI for the old head was green. TMap source documentation specifies insertion order; alias order is read/table/index. The 13 internal plus 2 adjacent types resolve the 12/13 inconsistency. The ResourceRef same-shape collision is established by the adapter test. Direct versus nested buffering behavior is tested as described above.

## Recommendation and limits

**Recommend A, macro-assisted for per-type exceptions, as continuation for the narrow prototype only.** All three source oracles have authored forms, and the macro reduces manual enum-mirror duplication. This is not production approval: current behavioral tests/CI and broader acceptance remain missing. B remains unchosen and unmeasured.

Broad acceptance (mixed reply, preflight, HTTP bodyless ping, push cache, operands/id-keyed path, and TypeScript strictness/raw parity) was **not attempted**. No production codec, client, or handlers changed; the item-3 model is not actual production `ListOp`; no production costs were measured. Re-reading source cannot establish test success. Final layout/visibility checks are pending orchestrator review, with no worker evidence available.
