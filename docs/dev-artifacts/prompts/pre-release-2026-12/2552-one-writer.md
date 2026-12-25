# #2552 One write thread per database instead of one per store

Read `00-common.md` first.

**Problem.** `crates/storage/shamir-storage/src/stores/storage_fjall/worker.rs` starts one OS thread per `FjallStore` on its first `insert` or `transact`: about two per table, so 1000 tables hold about 2000 threads. The comment there says all writes of one Fjall `Database` serialize on its journal mutex anyway.

**Wanted.** One lazily started write thread per open `Database` (one per repository), shared by its stores.

1. Confirm the claim about the journal mutex in the locked Fjall version (read its source in the cargo registry). If a part of the write runs outside the mutex and in parallel today, say so and measure it.
2. Keep: admission never blocks a runtime thread, the bounded queue, the error shapes, queued writes finish before the thread ends, a failed spawn is reported as now. `set` and `remove` stay where they are.
3. New hazards to settle, each with a test: one store with a full queue must not starve another beyond the queue order; dropping one store must not end the thread or lose the replies of the others; dropping the last handle ends the thread, releases the files (a reopen right after must work on Windows) and never joins a thread from itself; deleting a store while its writes are queued.
4. **Measurement, in CI, not here.** Extend `benches/storage_fjall_write_worker.rs` (`bench_scale_tool::Harness`, nothing else): 1, 8 and 64 stores of one database, 1 and 32 writers, `insert` and `transact`. The benchmark must also compile and run against the old code, so that the same file measures both: use the public API only. Add a manual workflow (`workflow_dispatch` only, inputs: two revisions) that runs it on both revisions on the same machine, alternating, at least 5 pairs, and prints the median of each cell and the ratio. Look first whether `.github/workflows/hot-path-ab.yml` with `scripts/bench/` can do it with a small addition; prefer that.
5. A test that counts write threads for one database with many stores (a counter behind `test-util`, not the process list).

Decision rule, applied by the orchestrator: it lands if no cell is slower by more than 5 %.

**Documents.** `crates/storage/shamir-storage/src/README.md` (line about one thread per store), comments that say "per store", `KNOWN_LIMITATIONS.md` if it names the threads, `CHANGELOG.md`.

Your files: `crates/storage/shamir-storage`, the bench workflow and `scripts/bench`. Not yours: other crates, `ci.yml`.
