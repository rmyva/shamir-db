# Vector snapshot consistency redesign (#2637)

Status: design proposal, not implemented. Scope: `shamir-index/shamir-vector`
snapshot codec and the background snapshot/compaction jobs.

## Problem

`snapshot::codec` builds a generation in three uncoordinated stages
(`crates/index/shamir-vector/src/snapshot/codec.rs`):

1. `codec.rs:682` — `hnsw_rs::file_dump` writes the f32 graph + data files
   into a TempDir, then the chunks are streamed into the store.
2. later — the quantized sections are dumped the same way.
3. `codec.rs:775` — the sidecar is built by scanning the adapter's live
   `scc::HashMap` cursors (`for_each_rid_map`, `for_each_rid_to_internal`,
   `for_each_deleted`) and the cross-section crc32 is computed over those
   snapshots of state taken at different moments.

A concurrent write or a quantization fit between stage 1 and stage 3 mixes
states: the dumped graph reflects time T1, the sidecar time T2. The crc32
cannot detect this — each stage is internally consistent, the combination is
not. Consequences: a vector present in the sidecar maps but absent from the
graph (search misses it), or the reverse (a graph node with no rid-map
entry, unreachable but counted in `live_count`). The runtime impact of the
fit case is unverified.

Prefix-based delta replay partially self-heals the write case:
`maintenance.rs` samples `applied_prefix` BEFORE the dump (`maintenance.rs:149`),
so a concurrent delta at or above the sampled boundary is NOT absorbed by
the dumped image and IS replayed on restart — it can repair the skew for
vectors written during the window. Deltas BELOW the sampled boundary cannot:
they are pruned as absorbed even if they landed after the graph stage saw
the graph. A fit has no delta at all, so fit-induced skew has no replay
correction. Nothing here is a confirmed permanent loss — the failure mode is
a mixed image that self-heals only for the in-window writes it covers.

## Requirements for the redesign

1. **Generation leases.** Every writer path (delta append, promote, delete)
   and every fit (SQ8 source fitting, compaction) must hold a lease on the
   snapshot generation it is mutating. A dump may only run when it holds a
   lease covering ALL of them, or the writers must stamp the generation they
   mutated so a dump can detect it was interleaved and retry.
2. **Cancellation of blocking jobs.** The `spawn_blocking` dump/fit jobs must
   be cancellable (cooperative check points, not thread kill); a lease
   released only after the job observes cancellation and stops mutating.
3. **Immutable consistent image before publication.** Capture one consistent
   image of graph + data + sidecar maps BEFORE any store key is written.
   Note the interim window the current code already tolerates: until the
   flip patches it in, the freshly dumped manifest carries
   `delta_applied_upto = 0`, so a crash there makes the next restart replay
   every surviving delta — safe only because the sampled prefix is not yet
   pruned. The existing maintenance reservation alone is NOT sufficient
   even for the copy variant: it excludes other snapshot/compaction jobs,
   not the writers or the fit, so writers AND fit must be frozen (or
   generation-leased) for the whole capture, whether the image is dumped in
   place or copied first and dumped from the frozen copy.
4. **Single watermark publication.** The final `delta_applied_upto` is
   published exactly once, together with the manifest, BEFORE batched
   cleanup. Cleanup (`flip_generation` prune batches) stays fail-safe: stale
   keys are harmless because the published boundary filters replay.
5. **Prefix replay limits stay.** Replay keeps the exclusive
   `delta_applied_upto` boundary contract; the redesign only guarantees that
   the boundary is published against an image that truly absorbed everything
   below it.

## Deterministic test plan

- **Mixed-state detector**: start a dump, upsert between the graph dump and
  the sidecar scan (inject a hook at the two stages); the current codec must
  produce a sidecar/graph disagreement (test asserts the redesign detects and
  retries instead of publishing).
- **Lease exclusion**: hold a writer lease, assert the dump does not start;
  release, assert it completes.
- **Cancellation**: start a dump, cancel the task mid-`spawn_blocking`,
  assert the lease is released and a following dump succeeds.
- **Watermark-once**: crash-injected failure between manifest publish and
  prune must leave the published boundary intact and replay skipping
  absorbed chunks (covered today by
  `vector_restore_tests::partial_prune_failure_leaves_valid_manifest_and_skips_absorbed_deltas`;
  keep as the regression oracle).
- **Edges**: zero-writer quiesce (lease immediately held), fit concurrent
  with dump on a quantized adapter, generation exhaustion guard.
