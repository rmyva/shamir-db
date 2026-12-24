# #2538 Last leftovers in the engine

Read `00-common.md` first. The branch holds all repairs of #2515 to #2536. The items come from reports of earlier agents: confirm each one, report those that do not hold.

Order (finish one before the next; stop and report rather than leave one half done):

1. Missing tests, counting work and not time:
   - work done by `update` and by `delete` over an indexed range at two table sizes;
   - the second check a pessimistic read makes after it got its lock, with a concurrent writer placed exactly between by a barrier or hook;
   - the direct reply path of indexed rows gives the bytes the ordinary path gives.
2. Yielding by work done: `DISTINCT`, `HAVING`, ordering of the group keys and the sort of a history read still hold the runtime thread over many rows. Use the helper #2534 introduced, no second one.
3. A `ranked` full text index reads every row on each open to count documents and lengths. Store the two numbers under the count seal (`open_count_seal`, `seal_counts` in `crates/engine/shamir-engine-tx/src/commit/core/durability_access.rs`). They count only after a clean stop; without a valid seal, or with an older store that has no such entry, the present full count runs. Tests: clean stop and reopen reads no rows; a stop without the seal counts again; writes between seal and stop never leave a wrong number. If the proof does not hold, change nothing and report why.

Your files: `crates/engine/shamir-engine*`, `crates/index`, `crates/storage`. Not yours: `crates/engine/shamir-db`, the server, the clients, `docs/guide-docs/guide`, `.github`, `scripts`.
