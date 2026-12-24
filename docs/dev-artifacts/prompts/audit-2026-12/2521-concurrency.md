# #2521 Waits without an end and occupied threads

Read `00-common.md` first. Reports: `20261224-073343-audit-group-3-concurrency.md` (F4, F6–F8, F10, F11, F13–F15), `20261224-073401-security-group-2-audit.md` (P2-12, and of P1-2 only the number of worker threads and `/healthz`), `20261224-073204-audit-group7-tests-and-ci.md` (46.1, 46.2).

First the P1:

- F6: opening a table holds the permit of the whole repository, so building one index keeps other tables from being read.
- F13: `CreateCursor`, `AsOf`, `History` and `PurgeHistory` never end under a stream of writes (`drain_all`). Drain up to the version taken at the start.
- F14 and P2-12: WASM functions and heavy computation occupy the worker threads without yielding, and their number is fixed at four. Yield by epoch or fuel; take the number of threads from the machine, with a setting; keep `/healthz` and cancellation answering.

Then F10 (the drainer is not restarted after a panic), F7, F8, F4, F11, F15, 46.1, 46.2 in this order.

Lock order: read the module documentation of `writer_drain_barrier` and `pre_commit_prelock` before you move a lock. Name in your report the order you rely on. Tests reproduce each wait with two tasks and a pause hook, bounded by a timeout that fails the test. Loom models belong to #2528.

Another task (#2515) changes `drain/` for the changefeed journal: keep your changes there small and name them.
