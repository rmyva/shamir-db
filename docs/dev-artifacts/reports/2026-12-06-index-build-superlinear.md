# #193 INDEX-BUILD-SUPERLINEAR — CREATE INDEX scaling recon (task #2141, rev 2)

**Verdict: the mechanism is NOT established.** No statement-level O(n²) loop over
row count was observed; the measurements imply a per-row cost that grows with n
(inference), and the strongest code-shaped candidate is now **H-A (rank 1):
the MVCC overlay-winner merge in `MvccStore::snapshot_stream_impl` /
`current_stream` is O(m²) in overlay winner count m.**
OBSERVED: `crates/storage/shamir-tx/src/mvcc_store/history/mvcc_history.rs:747-752`
materializes the overlay's per-key winner ≤ floor into a `TMap` at stream open;
`StreamingGroupByState::flush_group`
(`crates/storage/shamir-tx/src/mvcc_store/history/version_entry.rs:113-134`,
`shift_remove` at `:124`) removes each consumed winner with `TMap::shift_remove`
— order-preserving, **O(N) per removal**, documented "Repeated `shift_remove`
over N keys is O(N²)" in
`crates/foundation/shamir-collections/src/lib.rs:54-72` (TMap alias `:72`).
Every history group whose key has an overlay winner pays O(m) ⇒ O(m·g),
O(m²) when g ≈ m.
**H-B (rank 2): per-row transactional commits** in the sorted and index2
backfills (OBSERVED per-row work; superlinearity of each
commit is INFERENCE — see §3). H-A outranks the membuffer probe: it is an
explicit quadratic primitive on the enumeration path shared by *all* families
(rows are enumerated through `snapshot_stream`/`current_stream`/`list_stream`),
which fits "no family
finished at 1M, including online regular"; it also explains why the paced
writer (only 2k extra overlay keys) is not required for the slowdown — the
relevant overlay is the *preloaded table's pending winner set at scan open*,
temporally bounded ("bounded window", `mvcc_history.rs:737-746`) but with
**no hard cardinality bound** (INFERENCE: the "small side" comments cite no
evidence). Separating measurement: unknown until overlay size at scan open is
measured.

## 1. Calibration arithmetic (supplied measurements only; NOT re-derived)
| baseline | rows ratio | pure-quadratic time factor | observed factor | verdict |
|---|---|---|---|---|
| 5k 0.15 s → 100k | 20x | 400x ⇒ 60 s | ~1000x ⇒ 140–160 s | 2.3–2.7x above pure quadratic; fitted exponent ≈ 2.30 |
| 20k 1.0–2.8 s → 100k | 5x | 25x ⇒ 25–70 s | 50–160x (implied) | exceeds 25x ⇒ exponent 2.43–3.15 |
| 20k → 1M (≥1800 s) | 50x | 2500x ⇒ 2500–7000 s (42–117 min) | not finished | all baselines predict >30 min at 1M |
| 5k → 1M | 200x | 40000x ⇒ 6000 s | ≥1800 s | compatible with quadratic; exponent ≥1.77 lower-bound (if 1800 s used) |
Conclusion: **a single calibrated pure-quadratic term does not fit all points**
(5k→100k and 20k→100k overshoot quadratic by 2.3–6.3x; the 1M points are
consistent with quadratic-or-steeper). Compatible with exponent ≈ 2.3–3.2, a
mixed fixed + linear + superlinear profile, or differing code paths dominating
at different scales. No profile/exponent measurement exists here; the fit is
not established.

## 2. Writer interaction — required by code?

- Blocking families (unique, sorted, index2 fts/functional/vector, regular
  fallback): the code *blocks writers* — `unique_write_lock` + barrier held
  across the whole build (`write_domain_index_admitted.rs:156-174`,
  `:126-131`; `write_domain_index_core.rs:76-127`;
  `table_manager_sorted_index.rs:134-141`; doc `create.rs:413-431`). But
  nothing observed makes build time *depend* on writer activity; a paced
  writer contributes ≤2000 commits / ≤2000 extra overlay keys and ≤2000
  catch-up deltas (cap 10 iterations, `table_manager_index_mgmt.rs:25-27`).
- Online regular: barrier released before the Phase A scan
  (`write_domain_online_index.rs:99-106`) — writers proceed; none required.
- INFERENCE: writer-causality is unlikely; 8 ms pacing (≤16 s writer work)
  cannot account for 150 s. Smallest CI disambiguation (harness on
  `scale-envelope-1m`, absent here; **no writer-disable switch/env var
  exists** — verified by absence in this worktree): load 100k/200k/400k, run
  one blocking-family CREATE with writer disabled, record elapsed + overlay
  winner count at scan open. The counter is NOT instrumented today
  (`overlay.len()` at stream open, `mvcc_history.rs:747-752`, needs a new
  log/helper; missing switches = that instrumentation plus a
  `SHAMIR_F78_WRITER=off` env var). Quadratic-in-m predicts elapsed ∝ m² as
  the preloaded pending overlay grows with load size; m ≈ 0 at open ⇒ H-A
  excluded, H-B next.

## 3. Candidate ranking — linear work vs candidate superlinear functions

**Linear row work (OBSERVED, O(n) by construction, not superlinear by itself):**
- Per-row `plan_insert` + per-row `apply_index_ops` in the index2 backfill
  (`table_manager_index_mgmt.rs:182-191`; `write_ops.rs:67-102`) ⇒ **n
  separate `Store::transact` calls** — O(n), not O(n²). Each commit takes
  drain_lock + stripe guards + mutation_lock twice and delegates to the inner
  store (`storage_membuffer/store_impl.rs:16-60,341-351`). Whether commit
  cost *rises with store size* is INFERENCE — and the code does not establish
  commit = fsync (500 ms buffered drainer exists, `core.rs:59`; the
  fsync-per-commit comment in `write_ops.rs:72-77` applies to transactional
  backends only). Same per-row shape in the **sorted** backfill
  (`table_manager_sorted_index.rs:243-250` → `on_record_created` → plan →
  `apply_ops` → one `info_store.transact`;
  `sorted_index_manager/plan.rs:342-355,69-103,256-275`). So H-B applies to
  **sorted + index2 (fts/functional/vector)**, *not* unique (batches) and
  *not* regular-hash (batches per 1000: `create.rs:501-545`; online Phase A
  `write_domain_online_index.rs:150-232`).
- Unique: whole-table materialization + dup map + ONE giant `set_many`
  (`write_domain_index_admitted.rs:262-268`; `index_manager_unique/create.rs:138-195`).
  Do **not** attribute unique's cost to per-row commits; if unique is slow, the
  shared enumeration path (H-A) or the per-key existence probe
  (`store_impl.rs:412-413` + `core.rs:266-283`, n backing `get`s — growth
  INFERENCE) apply.

**Candidate superlinear function (OBSERVED primitive, impact INFERENCE until m
is measured):** H-A overlay `shift_remove` chain — O(m²) in overlay winners m;
affects every family that enumerates via MVCC streams (online regular Phase A
`snapshot_stream`, `write_domain_online_index.rs:120-126`; sorted `list_stream`,
`table_manager_sorted_index.rs:201`; index2 `backfill_index2_backend` →
`list_stream(1000)`, `table_manager_index_mgmt.rs:182`; unique
`collect_all_current_records`, `write_domain_index_admitted.rs:268`).
Fit: (a) hits ALL families incl. online regular at 1M — matches; (b) writer-on
barely changes it (2k extra overlay keys) — matches "writer irrelevant"; (c)
grows with preloaded size only if the pending overlay at scan open grows with
n — plausible but UNMEASURED (the "small side" comments at
`mvcc_history.rs:737-746` / `version_entry.rs:126-128` assert temporal
boundedness, not cardinality). Rank 1 by fit, unconfirmed.

## 4. Six-family trace (OBSERVED unless marked INFERENCE)

- **Regular online**: `create_index_admitted` (`write_domain_index_core.rs:12`)
  → micro-barrier + snapshot pin + register-at-Building + barrier-free Phase A
  (`phase_b_a_backfill`, `write_domain_online_index.rs:39`; stream
  `mvcc.snapshot_stream(1000, pin)` `:120-126`; per-batch build + one
  `write_postings_batch`/`set_many` per batch `:150-232`) → Phase C/D
  catch-up + publish (`:56-64`). Fallback (no changefeed): barrier held
  across the streamed backfill (`write_domain_index_core.rs:65-127`;
  `create.rs:440-593`, per-batch `set_many` `:527-540`).
- **Unique**: barrier + lock held across build
  (`write_domain_index_admitted.rs:144-174`), materializes all records
  (`:262-268`), in-memory dup detection
  (`index_manager_unique/create.rs:138-177`), one giant `set_many` (`:194`),
  then flag/gen bump + persist (`:197-243`).
- **Sorted**: `create_sorted_index_with_include(_admitted)`
  (`table_manager_sorted_index.rs:46,63`), `SORTED_INDEX_CREATE` barrier
  (`:134-141`), register-at-Building, then `list_stream(1000)` loop calling
  **`on_record_created` per row** (`:201-250`) → plan → one
  `info_store.transact` per row (`plan.rs:256-275`) → `mark_ready_at` after
  the loop.
- **FTS** (`write_domain_index_admitted.rs:191-222`): per row
  `FtsRankedBackend::plan_insert` tokenizes with freq, one SetPosting per
  token + one `BumpFtsStats` per doc (`fts_ranked_backend.rs:260-291`);
  `apply_index_ops` commits postings via one `store.transact` per ROW and
  stats in-memory per row (`write_ops.rs:81-99`); shared per-row
  `list_stream` backfill loop (`table_manager_index_mgmt.rs:182-191`).
- **Functional** (`write_domain_index_admitted.rs:223-283`): per row
  `FunctionalBackend::plan_insert` evaluates the scalar expr, NaN ⇒ no
  posting, else one SetPosting (`functional_backend.rs:175-194`); same
  per-row commit path.
- **Vector** (`write_domain_index_admitted.rs:284-366`, one per table
  `:296-310`): per row `VectorBackend::plan_insert` extracts the vector and
  upserts into the live HNSW graph immediately (ef_construct 200, m 16,
  `:344-365`) under a write lease, returns no ops
  (`shamir-vector/src/vector_backend/backend.rs:318-351`) — the graph
  mutation, not the store, is the per-row cost; same per-row loop.

## 5. Fix proposals

1. **Overlay removal O(m²) → O(m) (H-A). Local-cheap, ~1–2 days, safe pending
   proof.** In `flush_group` (`version_entry.rs:113-134`) replace
   `overlay.shift_remove(&key)` with `swap_remove` (TMap is
   `IndexMap<_,_,THasher>`, `shamir-collections/src/lib.rs:72`; order is not
   used for winner selection — comparison is by `ov_ver`; leftovers are
   later popped by `DrainOverlay`/`drain_overlay`) or convert
   `OverlayWinners` to a plain FxHashMap. After: expected O(1) per removal,
   O(m·g) → O(g). Invariant: merge semantics unchanged; ONLY iteration
   order of remaining overlay entries changes, affecting the
   **overlay-only tail** emission order. Whether any caller depends on that
   order is NOT established — proof test REQUIRED: byte-equivalence + (if a
   contract exists) order-equality of `current_stream`/`snapshot_stream`/
   `list_stream` output with and without the change, plus an adversarial
   large-overlay fixture (m ≫ batch). If unverifiable, DOCUMENT a row
   limit for 0.1.0 instead.
2. **Batch the per-row commits (H-B) — sorted + index2. Local-cheap, ~1–2
   days, 0.1.0-safe.** Accumulate ops per 1000-row batch and call
   `apply_index_ops` once per batch (`write_ops.rs:67-102` already collapses
   to one `transact`); mirror for sorted (per-row call site
   `table_manager_sorted_index.rs:243-250`; batched planner
   `plan_records_created_batch` exists, `plan.rs:107`). After: n/1000
   commits. Invariant: per-key op order within batch preserved
   (last-write-wins, `write_ops.rs:72-77`); crash granularity widens — safe
   because postings are idempotent and Building re-backfills
   (`descriptor.rs:32`, `lifecycle.rs:48-49`). Proof test: posting-set parity
   batched vs per-row (F-78 pattern, `create.rs:395-402`).
3. **Unique family streaming/bounded duplicate detection — design-heavy,
   ~3–5 days.** Documented deferred F-78 gap
   (`index_manager_unique/create.rs:87-106`); temporary unique backend whose
   set-primitive rejects duplicates. After: O(n) time, O(batch) memory.
   Risk: missed duplicate = correctness violation; proof test: duplicate
   table still rejected, peak memory bounded. 0.1.0: document row limit.
## 6. Correctness risks (separate)
- H-A fix changes overlay-tail emission order; stream-order contract
  unverified — needs the equivalence proof before shipping (fix 1).
- Batching backfills widens crash-durability granularity; relies on idempotent
  postings + F-72 Building persist-before-backfill order intact
  (`write_domain_index_admitted.rs:392-426`). Do NOT release the write
  barrier mid-build — reopens the F-57/F-70 lost-write race
  (`create.rs:413-431`). Unique dup-detection rewrite = highest risk
  (silent duplicates).
- EXISTING code-path risk (read/documentation evidence, not measured): the
  index2 staged-ops-plan is built at STAGE time, so a tx staged before the
  new backend exists can commit after registration with zero ops for it; F-50
  closes only functional/INSERT, leaving vector/fts/functional
  update/delete + sorted open — `write_domain_index_core.rs:137-177`. Also,
  sorted backfill failure leaves the definition durably `Building`, partial,
  planner-invisible until `doctor::repair()` (`table_manager_sorted_index.rs:188-206`).

*Labels: OBSERVED = read at the cited file:line here; INFERENCE = reasoned,
not measured. Measurements come solely from the supplied brief; nothing was
re-derived, benchmarked, built, or tested here.*
