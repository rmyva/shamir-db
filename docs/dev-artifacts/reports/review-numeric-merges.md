# Review — numeric-wire Rust merges (task #2343, part 2)

Read-only review of the field-id lane merges on `numeric-fk-int-2210`; base = worktree
`numeric-fkrevnum-2210` at `05bb11b55` (== the integration tip). Method: `git log
--merges`, per-merge diffs vs first parent, oracle = `docs/dev-artifacts/design/field-id-wire.md`
(§A, §B.1–§B.7) and `field-id-dictionary-delivery.md` (§§1–6). No build, test or compile
was run (repository policy); every claim below is from reading source and history.
Merges reviewed: rcl `92ac63bb8` (+ round-1 `6b80cfb17`), qbm `379c231ba`,
qtm `21563948e`, qtm2 `4cb101a6b` (**not merged** into the reviewed base — reviewed as a
pending diff whose merge-base is `5e1ea4fe8`), shpar `3524f103e`, hang `fb4322c51`.

## Findings (ranked)

### F1 · HIGH — delta refresh accepts a hole below the claimed watermark (contradicts §B.3)

`apply_dump_to_field_map` (`crates/client/shamir-client/src/interner_cache/ops.rs:181–206`)
validates only two things for a `since`-refresh: `watermark >= since` and every entry
`id > since`, then merges and advances the completeness watermark to the receipt's value
via the CAS-max `set_complete_epoch` (`cache.rs:41–55`). §B.3 requires validating
"interval coverage up to `W`" — the reply must cover **every** id in `(since, W]`. A
reply `W=10` carrying only `{7, 9}` (or `{}`) is accepted, `W` jumps to 10, and the next
refresh sends `since=10` — ids 6, 8, 10 are never fetched while the cache claims
completeness to 10. The same gap exists for a full dump (`since=None`): a claimed `W` is
accepted without checking that the delivered entries are the contiguous `1..=W` prefix,
although §B.2 defines `W` as the largest contiguous prefix and §B's status table warns
the server dump's max-ID is "not proof of completeness". The new unit tests
(`crates/client/shamir-client/src/tests/interner/ops_tests.rs:52–86`) cover watermark
regression and below-since entries but have no hole-below-W case. Suggested fix: derive
coverage from the delivered ids (contiguous run from `since+1`) and advance `W` only to
the end of that run, or refuse.

### F2 · HIGH — touch/refresh results are applied without re-checking the Inc fence (§B.7 race; the hinted `merge_touch` gap, confirmed)

`DictionaryCache::merge_touch`
(`crates/client/shamir-client/src/interner_cache/dictionary_cache.rs:149–165`) looks up
the entry by `(database, repo)` and inserts the touch pairs into `slot.map` inside
`update_sync` — **the closure never checks `slot.incarnation`**. The fence is read once
in `touch_repo` (`ops.rs:328`), the reply's Inc is checked against that snapshot
(`ops.rs:361–365`), but between that check and the merges a concurrent task on the same
shared `Client` can replace the entry: `record_dump` (`dictionary_cache.rs:118–142`,
called from `dump_repo` `ops.rs:253` and `refresh_repo` `ops.rs:300`) and
`apply_snapshots` (fresh authorization) both swap `RepoEntry` wholesale. The stale-Inc
pairs then populate a **replaced** cache — exactly what §B.7 forbids ("concurrent stale
responses cannot roll back or populate a replaced cache") — and ids are meaningful only
within one incarnation, so the mirror behind `Client::repo_scope` can silently carry
cross-incarnation bindings. The same apply-side race exists for the legacy `FieldMap`:
`touch_repo` inserts into `fm` at `ops.rs:384–387` after a concurrent dump may have run
`fm.clear()` (`ops.rs:247`) and repopulated it with the new Inc. No test covers any of
this (`merge_touch` has the single production caller `ops.rs:392`;
`dictionary_cache_tests.rs` covers only `apply_snapshots` replacement). Suggested fix:
pass the fence into `merge_touch` and skip/refuse on `slot.incarnation != fence` inside
the closure (scc's per-entry lock makes that check-and-apply atomic); re-check
`incarnation_of(...) == fence` immediately before applying to `fm` and to the mirror.

### F3 · MEDIUM — the new typed Inc refusals have no negative tests

The rcl round-2 refusals — refresh reply Inc ≠ fence (`ops.rs:292–297`), touch reply
Inc ≠ fence (`ops.rs:361–365`), non-record-21 reply at the slot
(`decode_dictionary_receipt`, `ops.rs:57–77`) — are asserted nowhere: the transport
fixtures (`cache_transport_tests.rs`) always echo the seeded `INC`, and the unit tests
exercise only `apply_dump_to_field_map` (which takes no Inc). A regression that drops
the Inc comparison would stay green. The count-mismatch and no-Inc-touch refusals both
got dedicated transport tests
(`rv_client_2b10814d_real_touch_count_mismatch_caches_nothing`,
`touch_without_cached_incarnation_is_typed_protocol_error`) — the Inc refusals deserve
the same two.

### F4 · MEDIUM — BatchOp ledger loses its third independent source (qtm2, forced but weaker)

`wire_dictionary_batchop_tests.rs` tied the protocol-spec JSON to **three** sources: the
scanned variants, the JSON ops array, and the `define_op_kinds!` macro arms (the pinned
numeric discriminant keys). qtm2 replaces the macro arms with keys derived from the scan
itself (`derived_op_key_pairs` = enumerate of `scan_batch_op_ops`), so the
JSON-vs-code key equality is now partly circular. This was forced: `define_op_kinds!`
no longer exists anywhere in production (`git grep define_op_kinds HEAD -- '*.rs'`
returns only the scan/test files), so the old test cannot pass — at the qtm2 base
`batchop_macro_path()`
(`wire_dictionary_scan_authorization.rs:445–476`) finds **0** sources and the pre-qtm2
test fails with "expected one define_op_kinds! source … found 0". Residual pinning is
real but weaker: the numeric tags remain pinned by the `numeric_vectors.json` byte
goldens and the ledger's mutation/truncation non-vacuity proof, but nothing
independently ties the spec JSON's key per variant to the `WireCodec` derive's
assignment. If the derive ever gains explicit tag attributes, this check will not
notice.

### F5 · LOW — removal-register probe scan fails open on missing files (qtm2)

`surface_scan.rs::read_sources`
(`wire_dictionary_ledger/removal_register/surface_scan.rs:167–181`) maps a `NotFound`
probe file to an empty string instead of erroring (needed because lanes delete whole
files, e.g. `shamir-transport-http`). A mis-typed pin now silently scans nothing and can
let a register row close on absent evidence; the "producer→reader evidence" workflow
rule is the only remaining guard.

### F6 · LOW — receipt decode discards the underlying member-3 error (qtm2)

`interner_ops.rs:421–437` (`DictionaryReceiptVisitor`, member 3) wraps the seed error in
`map_err(|_| ...)` with a fixed "member 3 does not match member 0 kind" message: the
refusal stays, but the diagnostic loses which entry/pair failed the shape.

### F7 · INFO — the rcl merge transiently broke `shamir-e2e`

`92ac63bb8` deleted `seed_numeric_key_batch` from `tests/matrix/common.rs` while
`tests/matrix/token/http/numeric.rs` (2 refs) and `tests/matrix/token/ws/numeric.rs`
(3 refs) still referenced it at that commit (`git grep` at `92ac63bb8`); the callers
disappeared only with the trsrv token-matrix removal merged later at `5e1ea4fe8`. No
impact on the reviewed head; it does show the merge point was not compile-checked
against `shamir-e2e` before landing. The seed scenario (forcing the upsert-MERGE branch
onto a pre-existing row) died with the token matrix per the owner decision; the
surviving numeric matrix never used it.

### F8 · INFO — small retargets verified correct

- qbm `when_tests.rs:368` reads `handles[4]` (the default case the test name names)
  instead of `handles[1]`; assertion content unchanged — index fix, not weakening.
- qbm `dictionary_tests.rs` zero-id refusals retargeted to `FieldId::new(0) == None`
  (the guard moved into the type — stronger than the old runtime check);
  `rename_moves_the_reverse_binding` → `rename_is_refused_and_reverse_binding_stays_put`
  is the intended semantic flip: §A makes `F` one side of a bijection, the old silent
  rebind in `field_dictionary.rs::refresh` violated it.
- qtm `preflight_hostile_tests.rs:537–556`: the duplicate-top-level-slot case now
  asserts the typed refusal "duplicate operation slot" (insert_strict) instead of
  documenting the last-value-wins collapse — stricter, and the hand-typed msgpack
  stimulus now really carries duplicates (the old serde_json roundtrip collapsed them
  before encoding).
- qtm `wire_fault_tests.rs`: the unknown-code negative moved 14 → 34 because the code
  enum grew to `0..=33`; `AmbiguousOutput` is pinned byte-exact with op trace + column.
- qtm2 `function_ops_tests.rs:203–256`: artifact-bearing CHECK keeps its typed sample
  and adds the exact wire refusal; the metadata-only form still round-trips.
- qtm2 `manifest.rs:255–262`: the ReplyRecord authorized set gains 21 (dictionary
  receipts) — matches the registry action in field-id-wire.md §"Registry actions".
- qtm `wire-dictionary.json`: the `StringOrSeq` decode-helper pin was removed because
  the helper no longer exists in the crate (deleted by an earlier read-production
  lane) — the pin was dead, not dodged.
- hang: `drop(permit)` before `execute_as` (`quarantine_termination_tests.rs:190–193`,
  `pull_cap_tests.rs:90–93`) fixes a real self-deadlock (the non-reentrant write domain
  is re-admitted by `RepoCore::get_table` inside `execute_as`); all original assertions
  preserved; the 30 s timeouts convert hangs into named failures.
  `get_record_cell_growth_tests.rs` replaces the empty-scope TODO with a real admitted
  fence (`live_scopes`), so the unknown-table refusal is actually reached instead of
  being preempted by the fence check. `bridge_ordering_tests.rs` decodes pushes through
  `decode_subscription_data` and asserts the tagged Keys variant — stronger than the
  old local `Version` struct.

## Verified faithful (highlights)

- rcl: typed record-21 decode is strict (exactly one record, exact variant, exact
  member kinds); touch pairs names to ids in exact request order with count + bijection
  validation before any apply; `W` is CAS-max so sparse touches never advance it;
  `clear()` discards both directions and both watermarks (unit-tested); touch without a
  known Inc fails closed before sending; e2e helpers bootstrap with op-60 and carry the
  real Inc in scope tables (FK1-D §6 TODOs resolved); the ambient-delta e2e tests were
  migrated, not weakened — exact id equality, watermark monotonicity, up-to-date delta
  changes nothing.
- qbm: `apply_snapshot` gained the missing intra-snapshot name→id check and
  `refresh`/`bind` refuse held-spelling rebinding — two genuine bijection holes fixed in
  the fail-closed direction, with tests pinning the fixed behavior; artifact-bearing
  function/validator ops assert the exact §13 wire refusal; the canonical-vector
  comparison moved from serde payload to typed per-op fields with unmapped-key panics
  and bit-exact bounds — no tolerance added.
- qtm: wire-dictionary scan pins resolve retired flat-file pins to folder modules with
  the exactly-one-match semantics preserved (`pin_matches_definition` requires a `/`
  boundary, so prefix ambiguities cannot match); `ReplResponse` added to the roundtrip
  table (coverage added); the `InternerDump` typed sample now exercises `since: Some(5)`.
- shpar: the ledger is compile-forced total — `variant_index` and `all_variants` are
  no-wildcard exhaustive matches on the production `BatchOp` enum, so a new variant
  fails the test build; `classification_is_total` pins indices to `0..93`; the cited
  gateway evidence (`db_gateway.rs` refuses only `BatchOp::Call` at :492, scope-binds
  the five data ops at :507–511) matches the code. The probes assert compile success
  plus builtin presence textually, not the emitted wire op — a coverage ledger, not a
  byte oracle.

## Not verifiable without a build

- Compilation, clippy, fmt and test outcomes for every touched file (all lanes).
- That the pre-qtm2 ledger test classes really fail at runtime — inferred from code
  (`batchop_macro_path` finds 0 sources ⇒ the old test panics), not executed.
- Runtime margins of the hang lane's 30 s timeouts; the actual deadlock reproduction;
  the `merge_touch` race was not demonstrated (no harness run).
- Whether qtm2's `is_wire_mode()` gate on `AggregateField` breaks a named-serde
  consumer outside the reviewed crates (benches/fixtures elsewhere).

## Gates

This lane's write set is this report only — no crate to gate. The orchestrator should
gate (for the already-merged lanes) `shamir-client`, `shamir-query-builder`,
`shamir-query-types`, `shamir-lang`, `shamir-server`, `shamir-e2e`; qtm2 additionally
touches only `shamir-query-types` plus the protocol-spec JSON.
