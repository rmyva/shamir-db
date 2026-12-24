# #2539 Opening repositories in parallel, and reopening in tests

Read `00-common.md` first. The branch holds all repairs of #2515 to #2536.

1. Item T of the performance report `20261224-072638-group-4-performance-audit.md`: repositories open one after the other (`open_repositories` in `crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_management/catalogue_repair/open.rs`). Open them side by side with a fixed small limit. First list what the loop relies on: order of repairs, quarantine of a repository that fails, renames, reclaimed folders, writes to the system store, memory during recovery. Whatever writes to the catalogue stays in one sequence and in a fixed order. One repository that fails to open must give the same result and message as today, and must not stop the others. The outcome must not depend on which repository finishes first. Test it with a repository that is held back and with one that fails.
   If "one writing thread per store" from the same item turns out to be a separate and larger change, do not start it: report what it would touch.
2. Test helpers that reopen a store wait with `sleep` until the file lock is free. #2534 introduced `close_for_reopen`; move the others to it. Known: `crates/engine/shamir-engine/src/repo/durability_tests/power_loss_bound_tests/reopen_tests.rs`; look for the rest in `shamir-db` tests (`reopen` helpers). Waiting for a child process to release its lock (`logical_dump/fixture.rs`, `seed_recovery_e2e/harness/child.rs`) stays as it is.

Your files: `crates/engine/shamir-db`, the reopen helpers in tests of `crates/engine/shamir-engine`. Not yours: production code of the other engine crates, the server, the clients, `.github`, `scripts`.
