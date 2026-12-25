# #2569 An index rebuilt at the open may come back empty

Read `00-common.md` first.

**Suspicion from reading (#2568), not reproduced.** At the open of a table every index2 backend runs `restore_on_open(info, data)` with `data = table.data_store()` (`shamir-engine-table/src/table_manager/admission/domain/barrier/write_domain_barrier.rs`, near 650). The rows of a versioned table live in the history store, so a rebuild reads nothing. A comment in `crates/engine/shamir-engine/tests/crash_recovery/vector_delta.rs` says the same. Then:
1. a vector index without a usable snapshot (missing, damaged, or of an older format, which `guide/06-search.md` §9 promises to rebuild from the rows) would be empty or hold only the delta chunks;
2. the statistics of a `ranked` full text index, rebuilt at every open, would be empty: other scores after a restart.
Queries would answer without an error.

**Wanted.**
1. Decide each point from the code, with `path:line`: which tables are versioned, what the data store holds for them and when, what each backend reads at the open, what `CREATE INDEX` and `repair` read (they may already use the right source).
2. If it holds: rebuild from what a reader of the last committed version sees, streamed, not collected in memory, without a second path beside the one `CREATE INDEX` uses. The order against the WAL replay matters: a row replayed later must not be missing or counted twice.
3. Tests, deterministic, through the table or repository interface: rows, index, close, remove or damage the snapshot, open, same hits as before; ranked search gives the same order and scores before and after a restart; delete and update between. State why each is red on the old code. Look also at functional and plain full text indexes and say why they are or are not affected.
4. Correct `guide/06-search.md` (both languages), `KNOWN_LIMITATIONS.md` (the item "Vector search after a restart" was added in your base) and `CHANGELOG.md`.
5. If the suspicion is wrong, say what refutes it, remove the item from `KNOWN_LIMITATIONS.md`, and keep the tests.

Your files: `crates/engine/shamir-engine-table`, `crates/index/shamir-index`, `crates/index/shamir-index-core`, `crates/index/shamir-vector`, tests in `crates/engine/shamir-engine` and `shamir-engine-tx`, the documents above.
