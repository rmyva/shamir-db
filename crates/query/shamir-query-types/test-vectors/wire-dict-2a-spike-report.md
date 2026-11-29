# WIRE-DICT-2a (#2049) spike report

## Ordered status

| Item | Result and evidence |
|---|---|
| 1. Exact adapter bytes | **CI-confirmed** on Ubuntu, Windows, and macOS for head `ff871d8d5` (dispatch `46216571555`), per user. Evidence: `wire_dict_spike.rs` checks the adapter serialization against Execute bytes in `wire-dict-spike.json` (325 bytes; `idx_events_status` is the 17-byte string marker `b1`, not `b0`) and response bytes `8200a56261746368018400c0018002900400` (18 bytes). These are source-traced adapter bytes, not production codec bytes; expected decoder missing op/kind failures remain, and production probes do not establish round-trip equality. |
| 2. Ambiguity oracles | **Baseline oracle CI-confirmed** on all three OSes at that head, per user. The round-4 revised adapter-bytes test is a later source edit and **pending CI**. It covers the adapter collision and distinct direct/nested operator behaviors described below. |
| 3. Macro model / comparison report | **Current source edits pending next CI.** The round-4 CI failure was in item 3: the test encoded with `rmp_serde::to_vec`, which uses compact mode and does not encode named struct maps expected by the strict map decoder. The source fix uses `rmp_serde::to_vec_named`; the payload is now a numeric map. The strict tag parser uses `UnsignedIndexSeed`, with negative-marker controls; relevant roundtrip types now derive the roundtrip traits. This is a source-level description of the fix, not a claim that it has passed CI. |

CI status above is user-reported for the specified head and dispatch. No local test run was accepted as evidence. Item 2's baseline CI result does not apply to its post-head adapter-bytes revision; item 3's current revision is pending CI.

## Evidence and scope

**A** here means the three test-only forms currently present: (1) explicit `ResourceRef` representation, (2) recursive `FilterValue` representation, and (3) `internally_tagged_wire_probe!`, a macro model generating source and indexed external-wire enums from one declaration. These are test oracles/probes, not a production wire codec or production implementation. The macro model is not a production `ListOp` mirror.

Observed source evidence: for `ResourceRef`, Database and Function serialize to the same adapter bytes; the explicit MessagePack form distinguishes them using one-entry numeric-index maps (indices 0 and 3) and has a roundtrip. `FilterValue` declaration IDs include Int=2, String=5, FnCall=9, Expr=10; Complex FnCall variant index=1 and Add index=0. Direct production `try_from_query_value` `$expr` accepts string and integer operators; nested `$fn` through untagged FnCall Content replay accepts a string operator but rejects an integer operator. The explicit numeric MessagePack mirror roundtrips and rejects the legacy string-key marker. These demonstrate separate paths, not a blanket operator rule. The macro oracle keeps the source `op` tag and snake-case name; its wire units are bare `[0]`, payloads one-entry maps `{1: payload}`, and its test roundtrips using a strict one-entry decoder.

Earlier source-count notes were 987 lines for `wire_dict_spike.rs` and 448 for `wire_dict_strict_decode.rs`; the current `wire_dict_ambiguity.rs` is 629 lines (rather than the earlier 518). Treat these as observed source-size indicators, not production LOC or measured implementation effort. No production costs or B costs have been measured.

## A against B

**B is a proposed derived wire codec generated per type.** Each production type would retain its source representation while a generated counterpart/adapter would encode and decode the indexed wire representation. B has not been built; all comparisons and maintenance assessments below are **judgments**, not measured findings. “Serde attrs touched” lists likely source annotations to inspect/change, not a claim that production attributes have already been modified.

| Category | What B would change vs A (judgment) | Serde attrs likely touched (judgment) | Failure modes unique/different (judgment) | Maintenance cost per type / new variant (judgment) |
|---|---|---|---|---|
| Internally tagged | A's macro demonstrates a paired wire enum for a narrow oracle; B would generate and use a paired representation for each selected production type, rather than relying on the source internally-tagged form at the wire boundary. | `tag`, `rename_all`, variant/field `rename`, and any `skip`/default behavior affecting the generated mapping. | A can fail through hand-maintained macro mapping, incorrect indexed payload shape, or test-only decoder gaps. B adds derive/codegen failures, source-to-wire mapping drift, and generated-code/serde compatibility failures; it could still encode an incorrect mapping. | A judgment: add/test a macro invocation and exceptions per type, with variant edits reflected in declarations. B judgment: generated baseline reduces repeated mapping, but each type needs derive integration and exception support; each new variant still needs a stable ID/mapping and regression coverage. |
| Untagged | A has a recursive test-only explicit form and separately exposes actual adapter ambiguity/Content replay behavior. B would generate a tagged/indexed wire choice for types currently inferred by untagged shape. | `untagged`, variant `rename`, and any skip/default/content-related annotations used in conversion. | A's risk is manual recursive coverage and faithfully matching nested deserialization behavior; untagged ambiguity/buffering can differ between direct and nested paths. B's different risks are generated tag/index mismatch and inability to preserve any callers relying on the old shape; generation does not prove adapter paths are equivalent. | A judgment: per-type exception mapping and child-variant updates are explicit work. B judgment: generator is reusable, but each type needs a mapping and compatibility tests; new variants need indices and generated conversion updates. |
| Flatten | Current A forms do not establish a flatten-specific production conversion. B would need generated logic to combine/split flattened fields while preserving the indexed representation. | `flatten`, plus related `rename`, `default`, `skip`, and unknown-field policy attrs. | A has no demonstrated flatten oracle here, so behavior remains unproven. B risks include key collisions, duplicate/unknown fields, and loss or misrouting of flattened values; generated logic may differ from serde's flatten buffering/merge semantics. | A judgment: exceptions likely need per-site handwritten coverage. B judgment: generator support is relatively complex and each flattened shape needs tests; adding a flattened field or variant requires revisiting mapping and collision behavior. |
| Hand-written | A's three forms do not replace handwritten `Serialize`/`Deserialize` implementations. B would need explicit integration or opt-in generated conversions, and cannot automatically infer arbitrary custom behavior. | No single attr set; inspect custom `serialize`/`deserialize`, `with`, `remote`, and any renames/skips that define the handwritten contract. | A risks divergence between the oracle and custom production implementation. B additionally risks bypassing custom invariants or silently omitting behavior when a handwritten type cannot participate in generation; a generated representation does not validate custom semantics. | A judgment: hand-maintained per-type exception and tests. B judgment: likely highest per-type integration cost; new variants require updating custom behavior/mapping and tests despite generation. |

## Inventory and design corrections

Inventory from design §3.4 (counts are not unique; `FilterValue` appears twice):

- Internal (13): DbRequest, DbResponse, ReplRequest, ReplResponse, ActivityRow, ListOp, VisibilityState, VisibilityWait, Temporal, Pagination, SelectItem, SelectExpr, Filter.
- Adjacent (2): SchemaMigrationAdminOp, SchemaMigrationOp.
- Untagged (7): ResourceRef, GroupRef, FnCall, SelectExprValue, AggregateField, NumDto, FilterValue.
- Flatten (2 sites): QueryEntry.op, FieldRuleDto.constraints.
- Handwritten (12): BatchOp, TableRef, QueryRecord, FilterValue, InsertedRecord, TransactionInfo, ListActivityReq, ListShapeStatsReq, ResetShapeStatsReq, RecordId, SecretString, QueryValue.

The design's total of 51 is stated, not independently recomputed or verified. Evidence-backed corrections noted in the earlier source review: value-9 source-map bytes are `810009`, distinct from the value-7 fixture `810007`; TMap source documentation specifies insertion order; alias order is read/table/index; the 13 internal plus 2 adjacent types resolve the 12/13 inconsistency. The ResourceRef same-shape collision is established by the adapter test. Direct versus nested buffering behavior is distinct as described above.

Broad oracles **not attempted**: mixed reply, preflight, HTTP bodyless ping, push cache, operands/id-keyed path, and TypeScript strictness/raw parity. No production codec, client, or handlers were changed; no production LOC, attribute, or effort costs were measured. The report does not establish final layout/visibility acceptance.

## Recommendation

**Recommend A, macro-assisted per-type exceptions, for now and for a narrow prototype only; B has not been built.** It is not production approval, and current item-2 revised and item-3 tests remain pending CI. Without building B and running the same oracles against it, whether B preserves the required serde/adapter behavior and lowers total maintenance cost is not provable.
