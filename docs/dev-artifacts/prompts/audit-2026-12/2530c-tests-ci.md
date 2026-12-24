# #2536 Leftovers in tests and CI

Read `00-common.md` first, then items 44.6, 46.3, 47.4 of `20261224-073204-audit-group7-tests-and-ci.md`. The items come from the reports of earlier agents: confirm each one before you repair it, and report the ones that do not hold. The branch holds all repairs of #2515 to #2533.

Order (one after the other; stop and report rather than leave one half done):

1. `loom` models for `RowCommitLocks` (`shamir-engine-tx` or where it lives) and for `BudgetGrowth` (`shamir-server-security`). Pattern: the existing models, module gate `#[cfg(all(test, loom))]`, names with `loom_model`, the job `loom-model` in `ci.yml`. No new feature of the `loom` crate: it would change `Cargo.lock`.
2. The background fsync of the WAL (`spawn_background_fsync`) wakes every 250 ms for each repository although nothing was written. It sleeps until there is something to sync; the promise "at most 250 ms unsynced" stays, and a write that races with falling asleep is still synced. Test with a counter and paused time.
3. Tests that use a sleep as synchronisation: find them by search, repair those in which the sleep decides about pass or fail, list the rest. No longer sleeps.
4. 46.3, 44.6 and 47.4 of the report.
5. `tools/fuzz`: is each target built and run by a job? If not, a weekly job in the fork-style of the existing weekly workflows, bounded in time. Findings of a target are not part of this task: report them.
6. A weekly run with `scope=workspace`, if none exists; it must not run more often and must be startable by hand.
7. Lock file of `tests/e2e` of the Node client and image digests: whatever CI downloads is pinned. Pin what is used today; raise nothing.

Your files: `.github`, `scripts/ci`, `tools`, `crates/storage/shamir-wal`, new test files, and the tests you repair. Do not change production code outside `shamir-wal` and what a loom model needs. Other agents work in `crates/engine`, `crates/index`, `crates/storage/shamir-tx`, `crates/server` and `crates/client` at the same time: touch only the test you repair there.
