# NUMERIC-NAMED-REMOVAL — decision report

**Disposition: all eight questions decided. No additional owner decision is required.** The binding owner record establishes the product boundary; the remaining questions concern implementation, verification and sequencing.

**Scope:** fork draft PR #335, numeric field-id integration candidate only. No upstream changes.

The release invariant is **one numeric OQL/DDL exchange, zero named emitters, zero named acceptors, zero selectors and zero positive legacy-network fixtures**. Preserving an independently justified local format is not compatibility support. Conversely, calling a conversion “local” does not excuse a named network fallback.

## Findings that change the starting assumptions

The inspected checkout is at `09f966738`. Several details have moved since the questions were prepared:

| Subject | Observed in this checkout | Consequence |
|---|---|---|
| Fixture counter | `named_surface.txt:37,113–118` records **2**, not 3, live fixtures. | Retire the two negative-only identities with evidence. |
| `db_handler_rps` | `crates/server/shamir-server/benches/db_handler_rps.rs:108,120–126,145` already uses `wire_encode`. | Do not repeat that migration. Other bench senders still need attention. |
| Server benches | Five other bench files retain named request encoding. | The retired `server-benches` probe is insufficient evidence of complete bench coverage. |
| Shell schema status | `crates/server/shamir-server/shell/commands/maintenance/versions.rs:72–88` already projects `TypedReplyDto::SchemaMigrationStatusResult` directly. | Keep this implementation as the model for remaining helpers. |
| Snapshot Keys | `bridge.rs:741–744` clones `_id` or substitutes `Null`; it does not explicitly restrict `_id` to strings. | The defect is the **source of identity**, not merely its scalar type. |

I have not independently reproduced the stated 134-hit scan or checked the current remote CI queue. Neither is needed to settle the decisions below.

For brevity, references to `register.rs` and `named_surface.txt` below are relative to:

`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/removal_register/`

---

## 1. Local/standards codecs vs mechanical zero gate

**Decision: (a) — introduce an exact, reviewed exemption manifest and retain a strict zero gate for all unexempted occurrences.**

**Reason:** The binding owner record explicitly preserves service and monitoring representations, stored history, seed artifacts and local contracts (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:27–34`). FK1 already specifies the solution: exact reviewed non-network call-site proofs, no crate-wide subtraction and no renaming to manufacture zero (`docs/dev-artifacts/design/field-id-wire.md:143`). The present `register.rs:333–345,515–520` applies the final zero check to the total mechanical scan, which cannot by itself distinguish a local ticket format from a database wire encoder; the former is concretely present at `crates/net/shamir-connect/src/server/state/ticket.rs:180,271`.

**Risk:** An exemption list could become a permanent hiding place for newly introduced named exchange. Limit it by making exceptions independently verifiable, exact and fail-closed.

### Implementation ruling for A1

Each exemption must contain:

- Stable identity, repository-relative path, enclosing symbol and exact codec operation.
- Responsible owner or lane, contract, endpoint or storage format.
- Binding decision or standards justification.
- Expected occurrence count and a sufficiently specific call-site fingerprint.
- Positive compatibility oracle and negative OQL/DDL reachability oracle.

The gate must report separately:

| Measure | Release requirement |
|---|---|
| Raw mechanical hits | Reported, not concealed |
| Reviewed exempt occurrences | Exact match to approved manifest |
| Unclassified occurrences | **0** |
| Stale, ambiguous or multiply matched exemptions | **0** |
| Live named emitters / acceptors / selectors / positive fixtures | **0 / 0 / 0 / 0** |

Perform subtraction at **occurrence level**, before aggregating by crate or token. Never exempt an entire file, module, crate, codec function name or transport.

Keep the owner-preserved bytes unchanged. Require a separate compatibility decision before changing any durable format. A production database should not incur an on-disk migration merely to satisfy a network-removal metric.

---

## 2. What counts as a remaining positive legacy fixture?

**Decision: keep refusal specimens; count only fixtures or producers that require successful named exchange. Retire both remaining negative-only fixture identities through A1, and complete the outstanding bench migrations.**

**Reason:** The original plan explicitly distinguishes refusal specimens from compatibility support (`docs/dev-artifacts/reports/2026-12-14-numeric-only-plan.md:93`), and FK1 expressly retains the old Ping bytes as refusal stimuli (`docs/dev-artifacts/design/field-id-wire.md:141`). The current E2E test expects named Ping refusal and a numeric error envelope (`crates/devtools/shamir-e2e/tests/matrix/legacy/legacy_named_reply.rs:19–38`), while the builder matrix describes and tests rejection of named frames (`crates/query/shamir-query-builder/tests/wire_ops_matrix.rs:282–305`). In this checkout the register already marks the `db_handler_rps` fixture retired, but other benchmark senders still contain named request encoding.

**Risk:** Retiring a row based on its label or one migrated file could conceal a working legacy producer elsewhere. Require an inventory of successful producers across benches, tests, examples and scripts, and independently pin the retained negative evidence.

### Fixture dispositions

| Identity | Decision |
|---|---|
| `e2e-legacy-capture` | Retire positive identity; preserve captured bytes and refusal test. |
| `builder-wire-ops-matrix` | Retire positive identity; preserve malformed/named specimens, numeric positive cases and rejection assertions. |
| `server-benches` | Keep the existing `db_handler_rps` retirement; open precise obligations for the other surviving named senders. |

The remaining bench sites observed are:

- `crates/server/shamir-server/benches/wire_pipelining.rs:132`
- `crates/server/shamir-server/benches/wire_latencies.rs:109`
- `crates/server/shamir-server/benches/subscription/throughput.rs:93`
- `crates/server/shamir-server/benches/subscription/fanout.rs:104`
- `crates/server/shamir-server/benches/subscription/delivery.rs:164`

Migrate request construction and corresponding reply decoding together. A benchmark intended to measure successful execution must assert that execution succeeded; measuring numeric refusal throughput instead would be a misleading performance result.

**The fixture counter may reach zero only when these uncovered positive obligations have also been resolved.** Registering an existing previously missed producer is an audited inventory correction, not permission to add a new legacy path.

---

## 3. How do we retire rows whose probe token is a surviving numeric symbol?

**Decision: replace ambiguous lexical probes through an A1-controlled migration, retain historical identities as tombstones, and independently register the numeric replacements and their behavioral proofs.**

**Reason:** The current probe implementation uses `text.contains(&row.token)` (`register.rs:239–278`), so it establishes spelling presence rather than the continued existence of a legacy mechanism. The actual ledger pins `IdPath` twice, `ReplicatedEvent` once and `encode_reply` for two emitters (`named_surface.txt:55,90,98,105,107`), even though FK1 requires numeric paths and replication members to survive (`docs/dev-artifacts/design/field-id-wire.md:70,143`). Deleting correct numeric types or cosmetically renaming helpers would undermine both the implementation and the integrity of the gate.

**Risk:** Probe replacement could silently weaken resurrection detection. Require a reviewed mapping from each existing identity to a legacy-specific prohibition and a positive replacement oracle, with a mutation test demonstrating that restoration of the forbidden behavior fails.

### Required row treatment

| Existing probe | Retirement proof | Surviving coverage |
|---|---|---|
| `ReplicatedEvent` | No named event interior emitted or accepted by either replication transport. | Numeric event/change/actor slot registry; peer interoperability and rejection vectors. |
| `IdPath` — both schema-rule rows | No textual schema-rule path accepted or emitted. | Numeric nonempty field-ID path tests, including mixed and stringified IDs. |
| `encode_reply` — native DB | No codec selection or named reply escape on any exit. | Numeric success, error and relevant exceptional reply paths. |
| `encode_reply` — subscription acknowledgement | No named acknowledgement or fallback. | Typed numeric grant, refusal and missing/skipped result behavior. |
| Captured Ping symbol | No successful named Ping producer or acceptor. | Immutable negative capture and numeric refusal assertions. |

A1 may extend the register schema or use a companion proof manifest. I prefer the **companion manifest plus explicit probe kinds**, preserving the existing counter and identity structures.

A retired identity must never acquire an arbitrary nonexistent token merely to satisfy `contains`. The replacement must identify a real forbidden mechanism, with behavioral evidence wherever lexical matching is insufficient.

---

## 4. Confirm exemptions for SCRAM and service/monitoring endpoints

**Decision: confirm fixed contract-specific exclusions for existing SCRAM authentication and service/monitoring representations. No SCRAM redesign or `/info` numeric conversion in this program.**

**Reason:** Q2 and Q3 are binding and explicit: existing SCRAM stays until the authentication redesign, while health, readiness, Prometheus and `/info` retain their current representations (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:28–29,41–54`). The token-removal review distinguishes the removed token REST/WS/HTTP-login perimeter from surviving SCRAM sessions and monitoring endpoints (`docs/dev-artifacts/reports/review-token-removal.md:7`). The remaining named `/info` serialization is visible at `crates/server/shamir-server-security/src/security/observability/mod.rs:818`.

**Risk:** An endpoint or transport exemption could accidentally exempt database traffic multiplexed over the same connection. Bind the exemption to the specific authentication message, session phase or monitoring route, never to the whole HTTP, WebSocket or connection implementation.

| Contract | Disposition | Required evidence |
|---|---|---|
| Existing SCRAM messages | Preserve until separate auth migration. | Existing auth compatibility; named DB payload refused after authentication. |
| Health/readiness | Preserve. | Service-response shape and absence of DB dispatch. |
| Prometheus | Preserve standard representation. | Monitoring contract and metric inventory. |
| `/info` | Preserve current negotiated representation. | Existing representation compatibility; no OQL/DDL dispatch. |
| Removed token/login/DB REST routes | Remain removed. | Route absence or explicit refusal, not an exemption. |
| Authenticated DB requests, replies, errors and pushes | Numeric only. | Role/body capture and named-input refusal. |

The separate authentication program remains subject to its existing owner-approved schedule. This decision neither postpones nor expands it.

---

## 5. Keys snapshot vs live key shape and reactive Batch/Call wrapper

**Decision: unify snapshot, journal/replay and live identity using the actual source storage key and its `DVal` representation. Deliver the inner reactive response for both Batch and Call, preserve child slots, bind Call’s sole result to slot 0, and fail closed on malformed wrappers.**

**Reason:** FK1 §16 explicitly requires source-scoped keys and values, nested reactive results rather than server wrappers, and Call result slot 0 (`docs/dev-artifacts/design/field-id-wire.md:56–58`). Snapshot delivery currently derives identity from `_id` or `Null` (`crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs:741–749`), whereas live Keys uses storage bytes through `key_value_from_storage_bytes` (`crates/server/shamir-server/src/engine/subscriptions/core/payload.rs:65–79,223–239`). Reactive Batch currently substitutes child results into outer metadata and falls back to the wrapper, while Call returns the wrapper directly (`crates/server/shamir-server/src/engine/subscriptions/flow/reactive.rs:111–139,230–234`).

**Risk:** Correcting only the final encoder can leave snapshot execution without the real identity, or produce metadata referring to a different slot namespace. Carry the required identity and child execution context through the internal execution path rather than trying to reconstruct either from projected records.

### 5.1 Keys and Records identity

- Obtain the storage key from the source record/read result, independently of projection and user fields.
- Use the same canonical storage-key conversion across snapshot, replay and live delivery.
- Preserve the source ordinal and pinned repository context; do not default to source zero unless it is actually source zero.
- Apply the same identity rule to Records and Keys.
- Preserve existing valid scalar-key semantics and the approved raw-key representation. Do not introduce a second snapshot-specific interpretation.
- If identity cannot be obtained, produce the defined failure outcome rather than inventing `Null` or falling back to `_id`.

### 5.2 Reactive result contract

| Delivery mode | Successful payload |
|---|---|
| Batch | Inner `BatchResponse` with its own returned operation slots and nested slot structure. |
| Call | Inner `BatchResponse` with the Call result at `OpSlot(0)`. |

**Batch must not collapse all child results into slot 0.** Slot 0 is the internal wrapper extraction point; it is also the sole public Call result slot, not a universal replacement for the Batch child slot map.

Execution plans and edge provenance must describe the delivered child namespace. Preserve transaction outcome and other metadata only where semantically applicable to that response; do not blindly copy parent metadata, invent child metadata or reintroduce ambient dictionary deltas. If necessary, change the internal execution handoff to retain child metadata that the current `SubBatch` value alone cannot recover.

Unexpected wrapper shape, absent required child result, wrong result variant or invalid slot mapping must produce the typed reactive failure, never an outer success payload.

### Mandatory CI oracles

1. Snapshot/live/replay key equivalence for missing `_id`, conflicting `_id`, numeric `_id` and binary storage identities.
2. Multiple sources, including identically named tables in different repositories.
3. Reactive Batch with multiple nontrivial child slots, nested results, dependencies and metadata.
4. Reactive Call with exactly one slot-0 result.
5. Malformed, skipped and missing wrapper results; no silent wrapper delivery.
6. Numeric-only payload inspection of the inner response, not just its outer push.

This is a correctness fix, not an optional cleanup.

---

## 6. Keep a local named `FilterValue` decoder or replace it?

**Decision: replace it with typed lowering in C2 and delete the named decoder and its `with_named_mode` dependency. Do not establish a permanent exemption for this conversion.**

**Reason:** `crates/query/shamir-query-types/src/read/filter/filter_value.rs:350–371` expressly forces named mode during marker conversion, including conversions performed inside wire-mode processing. The named decoder already limits the admitted marker set to `$fn`, `$expr` and `$cond` while refusing named reference forms (`crates/query/shamir-query-types/src/read/filter_value_decoder.rs:90–110`). FK1 requires typed executable operands and forbids interpreting arbitrary maps as executable merely because of their keys (`docs/dev-artifacts/design/field-id-wire.md:34`), making a mode-dependent generic decoder an unnecessary ambiguity at this boundary.

**Risk:** Replacing marker deserialization may change nested expression semantics, null handling, validation errors or the interpretation of ordinary user maps. Preserve the existing admitted local semantics through explicit typed conversions, with differential compatibility fixtures and strict context separation.

### C2 scope

- Construct typed function, expression and conditional nodes directly from explicitly admitted local builder representations.
- Preserve nested operand validation, depth limits, literal handling and error propagation.
- Continue refusing named `$ref`, `$query` and `$param` in this conversion path.
- Keep numeric wire operands on their typed numeric decoding path.
- Do not recognize a literal network document as an executable marker map.
- Remove the named decoder once all legitimate local callers have been migrated.

A temporary, precisely scoped migration exception is acceptable **only as an intermediate implementation state**, with an assigned removal lane and proof that it cannot accept named network operands. It is not the release disposition.

Q7 protects actual local contracts; it does not require preserving a generic internal decoder or a serialization-mode switch when neither is itself a durable contract.

---

## 7. Remove remaining hidden local named byte round trips now?

**Decision: yes. Remove presentation, builder and administrative helper round trips in this candidate. Preserve durable and genuinely embedded contract bytes under narrowly reviewed Q7 exemptions.**

**Reason:** Q5 expressly preserves readable presentation while removing hidden named-byte round trips; Q7 separately protects local contracts (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:31–33`). The shell status path has already demonstrated direct typed projection (`crates/server/shamir-server/shell/commands/maintenance/versions.rs:72–88`), while the builder still serializes and immediately deserializes values in `crates/query/shamir-query-builder/src/wire/to_wire.rs:10–11` and `crates/query/shamir-query-builder/src/wire/response/batch_response_ext.rs:87–93,187–191`. A temporary conversion buffer is not a persisted format simply because it uses the same serializer.

**Risk:** Direct conversion can subtly alter integer precision, binary/string distinctions, absent versus nil, enum representations and generic deserialization behavior. Pin those semantics before replacing helpers, and keep canonical persisted bytes independent of presentation projection.

### Site-by-site ruling

| Site | Decision |
|---|---|
| `crates/server/shamir-server/shell/commands/maintenance/versions.rs:72–88` | Already directly projected. Retain it; verify presentation and sanitization. |
| `crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs:185–190` | Replace `to_qv` serialization round trip with typed projection or a direct value serializer. |
| `crates/engine/shamir-db/src/shamir_db/execute/admin_ddl/schema_codec.rs:200–202,501–503` | Separate canonical schema compatibility from the temporary conversion mechanism. Replace transient conversions without changing canonical outputs; exempt only the actual persisted contract. |
| `crates/query/shamir-query-types/src/admin/types/changes_since_response/response.rs:56` | Replace transient conversion with a typed value view; preserve journal/history compatibility. |
| `crates/query/shamir-query-builder/src/wire/to_wire.rs:10–11` | Replace generic named-byte conversion with explicit typed lowering or a direct value adapter. |
| `crates/query/shamir-query-builder/src/wire/response/batch_response_ext.rs:87–93,187–191` | Use direct deserialization from the typed value/record representation; retain generic result APIs and meaningful errors. |
| Ticket plaintext, durable user directory, seed artifacts, audit/meta persistence, storage/index formats, established embedded contracts | Preserve their actual contract bytes and register exact Q7 exemptions. |

The determining question is: **does an independent consumer require these exact bytes, or are the bytes created only to convert one in-memory representation into another?**

Only the former qualifies as a contract exemption.

Do not replace MessagePack round trips with JSON round trips. That would exchange one hidden representation dependency for another and could introduce precision or binary-data regressions.

---

## 8. Sequencing while CI-fix lanes are active

**Decision: start cold, disjoint L0 work immediately. Hold shared and hot L1/L2 implementation until the active CI-fix queue is integrated and the baseline full tier is green. Give the integrator sole ownership of the coordinated C1 signature transition.**

**Reason:** The numeric-only plan explicitly requires distinct parallel write sets and coordinated changes to dependent signatures and tests (`docs/dev-artifacts/reports/2026-12-14-numeric-only-plan.md:74–89`). Recent numeric review evidence also illustrates why independently correct-looking source changes require integration-level validation, including dictionary watermark completeness (`docs/dev-artifacts/reports/review-numeric-merges.md:13–20`). With the supplied CI-fix queue touching protocol, persistence and client surfaces, running all removal lanes against moving shared interfaces would make failure attribution and integration substantially less reliable.

**Risk:** Waiting for green CI can serialize unrelated work or leave specialists idle. Permit planning, inventory, proof design and disjoint implementation now; prohibit only competing edits to shared surfaces until the integration barrier is satisfied.

### Authorized sequence

| Stage | Work authorized | Entry or exit condition |
|---|---|---|
| **L0 — now** | Exemption inventory, independent producer census, negative fixture evidence, disjoint bench conversions, isolated helper projections, subscription contract/test design. | Exclusive paths confirmed against active fix lanes. |
| **L1 — after baseline green** | A1 register/probe changes, remaining caller migrations, subscription identity and reactive response corrections, typed adapter groundwork. | CI fixes integrated; full tier green on the integrated baseline. |
| **L2 / C1** | Remove shared named network grammar, selectors, codec arguments and fallback branches; update all dependent callers and tests together. | Caller inventory complete; integrator owns the signature change. |
| **C2** | Remove remaining manual/generated named forms, mode-dependent lowering and obsolete decoder machinery. | Local contracts isolated; replacement projections available. |
| **D — close** | Four-zero register, exact exemption reconciliation, independent slot closure, cross-language vectors, live numeric success and legacy refusal evidence. | All release oracles green on the same candidate. |

Explicitly reserve `persistence_e2e.rs`, `handshake.rs`, active TS wire-dictionary/JSON paths and shared preflight, codec and reply signatures for coordinated integration while their fix lanes are active.

No temporary named compatibility reader, switch, retry, negotiation option or alternate production endpoint may be introduced for staging convenience.

The baseline CI status here is a **sequencing condition**, not a claim that I observed a particular workflow finish.

---

## Final release acceptance

The implementation lanes may proceed against the decisions above without further owner arbitration. The integrator should close NUMERIC-NAMED-REMOVAL only when all of the following hold:

- [ ] Named network emitters: **0**.
- [ ] Named network acceptors: **0**.
- [ ] Named selectors, fallback mechanisms and public switches: **0**.
- [ ] Positive legacy-network fixtures, including successful benchmark producers: **0**.
- [ ] Unclassified mechanical occurrences and stale exemptions: **0**.
- [ ] Numeric replacements have independent slot-level and producer-to-reader evidence.
- [ ] Historical named captures remain effective negative tests.
- [ ] Snapshot, replay and live storage identities agree.
- [ ] Reactive Batch/Call deliver child-scoped responses and reject malformed wrappers.
- [ ] Owner-preserved authentication, monitoring and durable contracts retain compatibility.
- [ ] Full-tier CI validates the same integrated fork candidate.

**OWNER-ONLY questions: none.** The owner has already settled the relevant product boundaries, and the decisions here implement those boundaries rather than expanding release scope.

## Decisions against the supplied recommendations

- **Q6 — stricter final disposition.** I reject a permanent local exemption as an alternative final outcome for the named `FilterValue` decoder. Its invocation inside wire-mode conversion makes typed separation the appropriate release requirement.
- **Q2 — corrected implementation target, not a policy disagreement.** The named `db_handler_rps` migration has already landed in this checkout. Complete the other five observed bench sender migrations instead.
- **Q7 — corrected implementation target, not a policy disagreement.** The shell status projection has already landed; preserve it rather than scheduling duplicate work.

All other recommendations are accepted, with the clarification in Q5 that reactive Batch retains its child operation slots rather than flattening all results into slot 0.

**Verification status:** read-only repository research and source inspection. No files changed, no builds or tests run, and no runtime or CI success claimed.
