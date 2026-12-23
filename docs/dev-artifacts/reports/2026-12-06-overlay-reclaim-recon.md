# Overlay-reclaim recon, round 2 (task #2141, 2026-12-06, read-only)

**Verdict.** The quadratic overlay enumeration is real and REACHABLE in production — but only
through the non-transactional TableManager write path and drain stalls, not through ordinary transactional client-batch writes. The wire tx path does not mark versions durable inline (D2 P1d-2b cutover): it writes the WAL and only the background drainer replays into `history` then runs
`gc_overlay_to`, so under steady transactional traffic the overlay stays bounded to the `(durable_watermark, last_committed]` window. The non-tx TableManager insert (`table_manager_crud.rs:243` → `set_versioned_no_wait` → `store.rs:498`) follows the inline-durable direct path (`store.rs:579-612`),
whose overlay entries are not GC'd by the direct write itself (`drain_step.rs:123-127` early return — and, absent a later successful drain, they persist until rename-drain/quiesce-GC/reopen; §1) — so that path — and any drain stall — can retain every row and make the quadratic `shift_remove` merge
(`version_entry.rs:124`) reachable. Replacing it with `swap_remove` changes the stream's overlay-only tail order; one consumer (`exporter.rs:215-220`) asserts strictly increasing keys, but its guards empty the overlay first (INFERRED); the equivalence is NOT proven and needs the §3 test. The quiesce
step's superlinear time is NOT established: `gc_upto` is O(N log N) candidate scanning plus per-entry `remove_if_current`, and the measured 14.5 s / 115.6 s covers the whole shutdown+drain+GC step with no split.

## 1. The production paths

OBSERVED — two write paths populate the overlay, at DIFFERENT points relative to the durable history write (no blanket claim holds for both):

- Direct (non-tx, batch) path: the durable history write comes FIRST — `self.history.transact(...)`
at `store.rs:573`, awaited and error-compensated (`store.rs:577-583`) — then `self.overlay.insert(...)` at `store.rs:600` (single) and `store.rs:736`/`:872` (batch), then `guard.commit()` (`store.rs:604`, `:745`, `:877`) and inline `gate.mark_durable(new_v)` (`store.rs:612`, `:754`). The P1d-1
comment (`store.rs:605-611`) says the non-tx path "keeps marking durable inline". `durable_watermark` tracks visibility in lock-step; no WAL entry exists to drain. PRODUCTION caller: `TableManager::create` routes inserts via `mvcc.set_versioned_no_wait(...)`
(`.../table_manager/operations/table_manager_crud.rs:243`, doc `:226-233`; `store.rs:494-499` — guarded engine callers only), i.e. the non-tx direct path is itself a production TableManager write path.
- Transactional wire path: NO history write at commit time at all — `apply_committed_visible`
(`crates/storage/shamir-tx/src/mvcc_store/history/mvcc_history.rs:493-569`) populates ONLY the overlay + cell + floor (doc `:495-505`: "Writes NO history and records NO ts"); the drainer's `write_committed_to_history` (`mvcc_history.rs:571`) is the sole history writer. `apply_data_batch` routes
there after the WAL entry is durable (`commit_phases.rs:694-703`, comment `:694-701`). So on this path the overlay is populated after the durable WAL write and BEFORE any history write exists — the reverse order from the direct path.
- The inline `gate.mark_durable(commit_version)` on the tx path is GONE — D2 P1d-2b comments at
`.../tx/commit/pipeline/phase/commit/legacy_and_lockfree.rs:162-167` and `.../phase/finalize.rs:93-99`; the commit path only calls `repo.drainer().wake()` (`legacy_and_lockfree.rs:168`, `finalize.rs:101`). WAL durability for a commit is decided by `commit_wal_durability` (`.../phase/commit/entry/durability_completion.rs:11-23`): configured `WalCommitTier::Synced` maps to `WalDurability::Synced` (WAL fsync semantics), `Buffered` to `WalDurability::Buffered`; the configured tier's default is Buffered. At `locked.rs:402-413` the commit awaits the WAL append's `completion`/`wal_completion` (synced ⇒ fsync completion) at `begin_grouped_ticketed`, BEFORE commit materialization. NEITHER case marks `durable_watermark` inline — on the attached MVCC tx path, history durability and overlay GC remain the background drainer's job. A client `VisibilityWait::Strict`/bounded setting (`shamir-server/src/boot/policy/transactions_config.rs:63-75`; implicit default strict or bounded, explicit override separate) is a DISTINCT control: it waits on the visible floor via `acknowledge_known_outcome` (`tail.rs:93-157`), not on `durable_watermark`; its backpressure may wake/park on durable progress only when the gap exceeds high (`tail.rs:231-233`, `:255-274`, `:310-355`) — it is NOT the per-ack synced durability guarantee.

OBSERVED — who calls `gc_overlay_to`: exactly two call sites, both in `shamir-tx` internals. The background drainer: `drain_step.rs:953` (`repo.per_table_mvcc().iter_sync(|_, mvcc| mvcc.gc_overlay_to(durable))`), guarded by `if drained > 0` (`drain_step.rs:937`) — the ONLY GLOBAL steady write-path
GC. And `MvccStore::drain_to_history` (`crates/storage/shamir-tx/src/mvcc_store/history/drain.rs:118`), reclaiming only globally-durable entries (comment `drain.rs:113-117`); its production caller is the table-rename force-drain `.../repo/instance/repo_instance/catalog.rs:637-649`
(`prepare_table_rename_admitted`, call at `:644`) — a TABLE-LOCAL forced drain so the physical store copy picks up overlay-only rows. No other production caller exists under `crates/engine` (retention admin `drain_all` at `admin_retention.rs:119` and temporal reads at `arms_read.rs:583` go through
the drainer).

OBSERVED — the early return: `drain_step.rs:123-127` (`dur >= vis` → settle, truncate, return Ok(0)) skips replay AND the GC at `:953`. On the wire path `dur < vis` while WAL entries are pending; the pass replays, `mark_durable` advances `dur`, and the GC drops overlay entries `<= durable`
(`store.rs:275-293`, `gc_upto` at `store.rs:279`).

CONCLUSION (observed mechanics, inferred load mixes): under steady transactional wire writes the overlay is bounded by the undrained `(durable, visible]` window (`drain_step.rs:941-944`). The non-tx TableManager path bypasses that GC (nothing to replay, early return): a steady PURE non-tx workload
has no GC trigger and its overlay grows with writes. But a later successful drainer pass with `drained > 0` runs the GLOBAL `gc_overlay_to(durable)` over ALL tables (`drain_step.rs:937`, `:950-954`) and can reclaim direct-write rows now `<= durable`; a rename drain, quiesce GC, or reopen do the
same. A drain stall (e.g. interner `pending_unsafe`, `drain_step.rs:118-121`) has the same effect on the tx path. The quadratic merge is therefore reachable in production through (a) non-tx TableManager bulk writes and (b) drain stalls — the original "harness-only" framing was wrong.

## 2. The consequence

OBSERVED: when the overlay does hold N rows, every full-table read pays it: `list_stream` / `current_stream` (`table_manager_streaming.rs:143-173`), full scans and pagination (`read/dispatch/collect.rs`, `paged.rs`), FK child scans (`fk_actions/plan.rs`, `fk_restrict.rs`), online index backfills
(`table_manager_index_mgmt.rs:182`, `table_manager_sorted_index.rs:207`), replication-seed export (`exporter.rs:204`), logical export (`rows.rs`), catalogue seeds (`seed_catalogue.rs`). At the measured curve a 1M-row overlay enumeration alone extrapolates to ~1,960 s. INFERRED: an operator notices
at ~10⁴–10⁵ overlay rows.

## 3. The quadratic merge, order contracts, and the wire path

OBSERVED — `snapshot_stream_impl` (`mvcc_history.rs:728-752`) materialises overlay winners into `OverlayWinners = TMap<Bytes, (u64, Bytes)>` (`version_entry.rs:44`); `TMap` is `IndexMap` (`crates/foundation/shamir-collections/src/lib.rs:72`) — order-preserving. `flush_group` does
`overlay.shift_remove(&key)` per history key (`version_entry.rs:124`, fn at `:113`): O(m) each, O(m²) total. Merge inputs are key-ascending on both sides: `snapshot_le` returns winners ascending (`version/versioned_overlay.rs:255-278`; ascending `iter()` per comment `:263`), the history side streams
ascending, so removals happen in insertion order and each shifts the remaining m−k tail. Illustrative arithmetic (INFERRED attribution, NOT profiling; not proof): m = 20k ⇒ ≈ m(m−1)/2 ≈ 2·10⁸ shifted entries; at ≈ 40 B per shifted entry (Bytes key + version + tuple value, order of magnitude only)
that is ≈ 8 GB memory traffic, so measured 785 ms ⇒ ≈ 10 GB/s — plausible sequential memmove. m = 40k ⇒ ≈ 8·10⁸ × 40 B ≈ 32 GB ⇒ predicted ≈ 3.2 s, matching measured 3,228 ms at the same ≈ 10 GB/s. Consistent with `shift_remove` dominant (ratios 4.11, exponent 2.04); not proof.

OBSERVED — order contracts of consumers (the tail is emitted via `leftover.pop()`, `version_entry.rs:299`, i.e. DESCENDING key order, while history rows stream ascending):

- Replication-seed exporter CONSUMES `mvcc_snapshot_stream` and REJECTS non-increasing keys
(`.../sync/replication_seed/export/exporter.rs:204-220`, check at `:215-220`) — a real order dependency. The export path is gated by `prepare_seed` (`exporter.rs:87` → `.../seed/prepare_seed.rs`): quiesce commits (`:30`), then `repo.drainer().drain_all(...)` (`:43`) looping `drain_step` until it
drains nothing (`truncate.rs:179-203`) — the drainer pass GCs every WAL-drained entry. INFERRED: after those barriers the overlay holds no overlay-only keys, so the tail is empty and the strict-increase check sees pure ascending history. Not tested; `swap_remove` must be treated as UNSAFE until a
test proves the exporter accepts a `swap_remove`-built stream under mixed history+overlay state.
- Index backfills are keyed per-row and order-free: `backfill_index2_backend` iterates
`list_stream(1000)` calling `backend.plan_insert(rid, &val)` per record (`table_manager_index_mgmt.rs:182-191`); sorted-index backfill calls `sorted_indexes.on_record_created(&id, &record, 0)` per record (`table_manager_sorted_index.rs:207-251`); neither compares across rows. ORDER BY read paths
sort explicitly after collection (`collect.rs:109-169` top-k guard, `:389-391` plain sort). CORRECTION: the streaming/plain group-by state does NOT key on record id — `try_apply_group_by` (`shamir-engine-query/.../aggregation/group_execution.rs:41-90`) receives `raw_acc: &[(RecordId, Bytes)]`
(`collect.rs:364`) and builds groups keyed by typed `Vec<GroupKeyItem>` FIELD VALUES driving an IndexMap (`:70-79`); record id is carried per group only for projection. No cross-batch stream-order dependence OBSERVED.
- Cursor path: `create_cursor`/`fetch_next` reads are `Temporal::AsOf` (`cursor_handlers/handlers.rs:157-181` comment) with a best-effort `drain_all` for cost only (`:181-186`). `read_as_of` is at `shamir-engine-table/read/planning/read_temporal.rs:50`; its enumeration is `list_stream_with_tombstones` → `current_stream_with_tombstones` (per-id point reads probing the overlay first,
`handlers.rs:159-178`), NOT the tx-snapshot stream; `committed_stream_tx` (`table_manager/accessors/table_manager_streaming.rs:376-390`) is the separate tx-pinned `snapshot_stream` source for Snapshot/Serializable txs (`:387`), inheriting the exact stream contract (history ascending, overlay-only
tail via `leftover.pop()` descending, `version_entry.rs:299`; the merge-join never re-sorts). Page ordering: offset pages over an unsorted scan preserve scan order only if no ORDER BY re-sorts; keyset pages order from the index seek (`read_asof_seek.rs:181`; `read_temporal.rs:152-176` fast path).
With no `order_by`, the code seen imposes no ordering expectation — UNSPECIFIED. `swap_remove` changes the tail order the tx-snapshot stream and any offset-paged consumer over it sees; order sensitivity here is OBSERVED/INFERRED, not proven end-to-end.
- Replication: a grep of `crates/server/shamir-sync/src/sync/replication/` shows NO
`snapshot_stream`/`current_stream` use — the only replication snapshot consuming the stream is the seed exporter (`exporter.rs:205`, strict-ascending guard `:215-220`); other `mvcc_snapshot_stream` callers are catalogue seeds (`seed_catalogue.rs:226`) and logical export (`rows.rs:47`), which assert
no ordering (read directly).

CONSEQUENCE: `swap_remove` (or a plain hash map) is only safe if the leftover-tail emission (`version_entry.rs:266`, `:299`) is order-normalised or every consumer is proven order-free. Required test (proposed, not run): a `snapshot_stream`/`current_stream` test under mixed history+overlay keys
asserting (a) set-equality, (b) per-batch key correctness, and (c) that `export`'s strictly-increasing validation (`exporter.rs:215-220`) accepts the stream both before and after swapping `shift_remove` → `swap_remove`; extend `.../mvcc_store/tests/overlay_tests/` (existing merge tests at
`overlay_merge_tests.rs:252-384` cover content, not cross-batch order).

OBSERVED — wire path trace, decode → batch executor → tx commit → WAL → drainer/materialization (default vs synced). Decode: REST bodies decode at `.../http_rest/executor.rs:238` (`rmp_serde::from_slice::<DbRequest>`); native WS frames arrive as `RequestEnvelope` (decode `envelope.rs:138`), payload
decoded at `.../db_handler/handler/core.rs:564-565`; the `DbRequest::Execute` arm dispatches to `execute_with_rid` at `core.rs:639-646` (defined `repo_admin/execute.rs:84`). Batch executor: `execute_with_rid` → `execute_batch`/ `execute_batch_impl`; the transactional branch
(`query/batch/exec/batch_execute/executor.rs:301-360`, branch at `:333-343`) routes to `execute_transactional_impl`, which begins the tx (`transactional.rs:217-224`, `repo.begin_tx(iso)`) and commits via `commit_tx_with_cancel` (`transactional.rs:310-318`). Commit / WAL: `locked.rs:402-413` calls
`wal.begin_grouped_ticketed` with `commit_wal_durability` (`durability_completion.rs:11`), awaits the completion and runs `wal_completion` (`:408-409`). After the WAL entry exists, the lockfree path offers the SAME persisted entry to the drainer window (`repo.drainer().offer(wal_entry_arc)`,
`legacy_and_lockfree.rs:72`, comment `:64-70`) — no copy — then PREPARES the journal event at `:75-78` via `prepare_journal_event` (`journal_access.rs:114-130`): that only wraps the event (derived from the WAL entry, `:74-76`) in an `Arc` plus the changefeed handle — a PREPARED event, not a separate
journal append; no independent journal persistence call on the standard path was observed, so none is asserted beyond preparation. Materialization: Phase 5a `materialize.rs:83-113` fans `apply_data_batch` per table (`:97-107`), which routes attached MVCC tables to `apply_committed_visible`
(`commit_phases.rs:694-703`) — overlay+cell+floor only; rare unattached tables take a direct inline durable write. Post publish, `finalize.rs:93-100` (inline `mark_durable` GONE per `:91-97`) wakes the drainer (`repo.drainer().wake()`). Durability: a `synced` tier commit has already awaited WAL fsync completion at `locked.rs:402-413` (via `wal_durability_for`, `durability_completion.rs:11-23`) — it does NOT additionally wait on the durable watermark, and NEITHER tier marks anything durable inline on the tx path. Any tail wait on the visible floor comes from the separate `VisibilityWait` control (`tail.rs:93-157`), not from `synced` durability. The drainer replays into `history`, advances `mark_durable`, truncates WAL, GCs overlay (`drain_step.rs:937-954`).

## 4. The reclaim cost

OBSERVED — `gc_upto` → `gc_candidates` (`versioned_overlay.rs:200-232`): per candidate entry below the threshold, clones the `(version, RecordKey)` key, then `remove_if_current` — one `scc::TreeIndex` `range(..).next()` per iteration plus a removal; it never yields (`:209-231`). The GC itself is O(N
log N)-ish, not quadratic. The two production GC triggers (drainer `drain_step.rs:953`; rename-forced `drain.rs:118`) share this cost; the rename drain adds the table-local history write walk first (`drain.rs:52-112`, timed at `catalog.rs:642-647`). The measured 14.5 s / 115.6 s is the WHOLE quiesce
step (persist counter + `shutdown_clean` + journal writer stop + read watermark + GC); `shutdown_clean` waits under one absolute deadline (`.../lifecycle/recovery/clean_horizon_shutdown_impl.rs:32-92`). INFERRED candidates for the superlinear term: shutdown drain flushing N history writes,
`gc_candidates` tree-descents on a 40k tree, tombstone side effects — NOT established, and none is the identified quadratic `shift_remove`. Separately, `gc_overlay_to` also runs `self.pending_ts.retain_sync(|v, _| *v > durable_watermark)` (`store.rs:285`), a whole-map O(P) sweep SEPARATE from the
per-entry overlay loop; per candidate, `remove_if_current` removes from `mutations` plus the two trees and adjusts atomic counters with no `scc` `.len()` there (`versioned_overlay.rs:134-148`). The retain_sync share of the 14.5/115.6 s is unmeasured. Separating test (not run): the existing bench
`overlay_gc_cost_vs_depth.rs` measures `gc_upto` vs depth; running it at 20k/40k on CI and comparing against the totals would attribute the time.

## 5. The operator workaround

OBSERVED — restart/reopen is correct for the quadratic scan. The overlay is pure in-memory (`versioned_overlay.rs:50-60`, no persistence code); a fresh store is built at table open (`store.rs:191-199`) and the wire attach happens at cold open (`.../tx/commit/core/catalog_access.rs:309-314`). Post-restart enumeration serves from `history` (`store.rs:253-256` doc) and is fast (measured 22/46 ms; `CREATE INDEX` 481/991 ms). Restart loses no committed data (F6b fsync contract, `drain.rs:129-135`); a table rename also force-drains (`catalog.rs:644`).

## 6. Correctness risks

- OBSERVED, low: `pending_ts` sweep in `gc_overlay_to` is the sole reclamation site for commit-time
stamps (`store.rs:284-291`); on the non-tx path stamps leak in memory — memory growth, not correctness.
- OBSERVED, none found that loses data: `gc_upto(durable, u64::MAX)` drops overlay entries only after
they are durable in history (`store.rs:249-268`); no snapshot floor needed by design. The rename force-drain is idempotent and table-local (`drain.rs:113-117`, `catalog.rs:623-632`); deeper `drain_step.rs` replay atomicity audit is out of scope.

## Launch summary (12 lines)

1. Changed: only `docs/dev-artifacts/reports/2026-12-06-overlay-reclaim-recon.md` (this file); no source touched.
2. Corrections from review: §1 intro now states the two paths' DIFFERENT overlay timings — direct path writes history first (`store.rs:573`) then overlay before `guard.commit()`; tx path (`apply_committed_visible`, `mvcc_history.rs:493-569`) writes NO history, only overlay+cell+floor, after the durable WAL write (`commit_phases.rs:694-703`).
3. Also corrected: `drain_to_history` HAS a production caller (table rename, `catalog.rs:644`); non-tx direct path IS a production TableManager write path (`table_manager_crud.rs:243`); group-by keys on FIELD values, not record id (`group_execution.rs:41-90`).
4. Verdict: quadratic merge reachable in production via non-tx TableManager writes and drain stalls; tx path keeps the overlay bounded; a later `drained > 0` drainer pass can also GC non-tx overlay rows.
5. Quadratic arithmetic added (§3, INFERRED illustration, not profiling/proof): m=20k ⇒ ≈m(m−1)/2 ≈ 2·10⁸ shifts × ≈40 B ≈ 8 GB ⇒ 785 ms ≈ 10 GB/s; m=40k ⇒ ≈32 GB ⇒ ≈3.2 s vs measured 3,228 ms; inputs key-ascending (`versioned_overlay.rs:255-278`, `version_entry.rs:113`/`:124`).
6. Cursor order clarified: reads are Temporal::AsOf (`handlers.rs:157-181`), enumeration via `read_as_of` (`read_temporal.rs:50`) → `current_stream_with_tombstones`; `committed_stream_tx` (`table_manager_streaming.rs:376-390`) is the separate tx-snapshot stream source; page order unspecified without ORDER BY (INFERRED for keyset seek); exporter remains the strict order consumer (`exporter.rs:215-220`).
7. Wire path traced decode → executor → commit → WAL → drainer: `core.rs:639-646` → `execute_with_rid` (`repo_admin/execute.rs:84`) → tx branch (`executor.rs:301-360`, `transactional.rs:217-224`/`:310-318`) → `locked.rs:402-413` WAL → drainer offer (`legacy_and_lockfree.rs:72`), journal event PREPARED not appended (`:75-78`, `journal_access.rs:114-130`), materialize (`materialize.rs:83-113`), drainer wake (`finalize.rs:93-100`).
8. Durability stated precisely: `synced` = WAL fsync completion awaited at `locked.rs:402-413` (`durability_completion.rs:11-23`); default tier is Buffered; `durable_watermark` is never marked inline on the tx path; `VisibilityWait` (`tail.rs:93-157`) is a separate visible-floor wait, not synced durability; `swap_remove` treated as NOT safe (§3 test proposed); no fix decided or implemented.
9. Gate: `python -I scripts/ci/check_layout.py` run after the final edit — real output below.
10. Not done: no cargo check/clippy/fmt, no tests, no benches, no harness rerun — prohibited by the compile/build/test policy and read-only lane; quiesce split (§4) and the stream/exporter order test remain open.
11. Report is 200 lines or fewer, English, verdict first, all claims cited; reports directory has exactly 1 entry; report file is untracked (not Git-listed).

Gate output (real):
```
layout check: OK (0 baselined, 0 hint(s))
EXIT=0
```
