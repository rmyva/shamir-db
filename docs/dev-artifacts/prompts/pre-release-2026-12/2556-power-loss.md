# #2556 A test that loses what was not synced

Read `00-common.md` first.

**Problem.** The crash tests kill the process. The page cache of the system survives that, so a forgotten `fsync` is invisible to every test (`KNOWN_LIMITATIONS.md` near lines 702 and 945). The guide promises that a `synced` write survives a power loss.

**Wanted.** A Linux CI job that runs the real server or engine on a file system which drops unsynced data on command, then reopens and checks.

1. Choose the means by reading, and give your reason: LazyFS (FUSE 3, pinned commit, built in the job; does not catch a forgotten directory `fsync`) or `dm-log-writes`/`dm-flakey` on a loop device if hosted runners allow it. If one of them also covers the directory `fsync`, that counts for it. Pin every download by commit and hash.
2. Scenario: a workload with a fixed, printed seed writes through several tables with indexes, in batches and transactions, and records every acknowledged `synced` commit outside the tested file system. At several points, some of them inside a commit, a segment roll-over, a checkpoint and the creation of a repository: drop unsynced data, stop the process hard, reopen.
3. After each reopen: every acknowledged `synced` commit is there and whole; no transaction is there in part; indexes agree with a scan; the store accepts new writes. For the default durability: the server opens and what it holds is a consistent prefix.
4. Prove that the test can fail: a run with sync calls made ineffective (a `test-util` switch or the file system option) must be red. Keep that as a step of the job.
5. The workload program lives beside the existing crash tests (`crates/engine/shamir-engine/tests/crash_recovery.rs`, `shamir-e2e`): reuse their fixtures. It is skipped with a clear message when the file system is not given by the environment, and the job fails if it was skipped.
6. `.github/workflows/power-loss.yml`: `schedule` (weekly) and `workflow_dispatch`; not a required check. A failure uploads the directory and prints the seed and the point.

If reading the code shows a missing sync, report it with `path:line`; repair it only if it is one obvious call.

**Documents.** `KNOWN_LIMITATIONS.md` (what is now proven and what is not), `guide/02-durability.md` is NOT yours (it is being translated): give the sentence for it in your report. `CHANGELOG.md`.

Your files: the new workflow and its scripts under `scripts/ci/`, the test program, the documents above. Not yours: `ci.yml`, `tools/fuzz`.
