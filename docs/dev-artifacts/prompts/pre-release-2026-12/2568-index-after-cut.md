# #2568 After a power cut the index and the change journal remember a write that is gone

Read `00-common.md` first, then `2567-lost-write-returns.md`. #2567 is repaired in your base: the store receives a row only after the WAL frame of its commit is on disk (`bound_to_durable_wal` in `shamir-engine-tx/src/drain/drainer/window.rs`).

**Problem, found by reading, not reproduced.** Index entries and `__changelog__` are written to the store at commit, before the fsync of the WAL (`commit/pipeline/phase/materialize.rs`, `apply_index_batch`). With the default durability a power cut can keep them and lose the commit:
1. a unique value of the lost write is refused as taken, until the index is created again;
2. the journal holds an event of a version that a later commit gets again: what does a follower or `changesSince` see?
3. other things written at commit: counters, full text statistics, vector snapshots, the interner. List each with a verdict.

**Wanted.**
1. Prove or refute each point in the code with `path:line`.
2. Repair what is true. Two directions: (a) at the reopen after an unclean stop, remove entries above the recovered version; preferably found through a bounded record of what was written ahead, not by a scan of every index; (b) do not write them ahead of the WAL, as the rows now. Weigh: no fsync per commit, visibility of the index right after the commit stays, a clean start stays as fast as today. Say which you chose and why.
3. Deterministic tests without LazyFS (see `tests/drain/truncation/power_cut_tests.rs`): insert a unique value, lose it, insert it again: accepted. A lost event is not served. State why each is red on the old code.
4. The harness `crates/devtools/shamir-e2e/examples/power_loss`: after a cut, write a lost unique key of `orders` again and require success.
5. Take the limitation out of `KNOWN_LIMITATIONS.md` §9 as far as it no longer holds; `CHANGELOG.md`.

If the repair turns out large (a new on-disk format, or more than one crate boundary changed), stop after point 1 with a design of one page instead of code.

Your files: `crates/engine/shamir-engine-tx`, `crates/engine/shamir-engine-repo`, `crates/index/shamir-index-core`, `crates/index/shamir-index`, `crates/storage/shamir-tx`, the harness, the documents above.
