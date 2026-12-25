# #2567 After a power cut a lost write is absent, and later it is back

Read `00-common.md` first.

**Evidence** (first run of `power-loss.yml`, seed 2556, scenario `default-durability`). All `synced` points passed. With the default durability:
1. Operations 2 to 41 are acknowledged as `buffered`, then the power is cut. After the reopen 2 to 39 are there; 40 and 41 are not. That is allowed.
2. The verifier writes 42 to 45 with `synced`; the writer goes on to 86; the power is cut again. After that reopen operation 40 is there. That is not allowed: a reader saw it absent.
3. In the saved files the value of operation 40 lies in the journal of the store (`main/0.jnl`) between those of 39 and 42; 41 is nowhere. The WAL folder holds one empty segment. The copy of the files was made after the second cut, so it does not show the state of the first one.

**Suspicion, not a finding.** The background drain moves a commit into the store, and the store is synced before the WAL frame of that commit is. The cut keeps the row version and loses the frame. The reopen sets the visible version below it, so it is hidden, and it shows once later commits raise that version. Another explanation: a replay that finishes after the first read.

**Wanted.**
1. Find the mechanism in the code and prove it: name every step with `path:line`. Do not edit product code before one mechanism explains all three facts. If it is the harness or LazyFS, say so and repair the harness.
2. If the suspicion holds, answer from the code: can a new commit get the version number of the hidden one, and which of them is then read? Can a transaction over two tables come back in part? Do indexes and row counters agree with a hidden row? Does the same happen under `synced` when a `buffered` commit runs beside it?
3. The smallest repair that restores the rule: what the store holds durably is never ahead of the durable WAL, or what is ahead is removed at the reopen before anyone reads. Weigh the cost for the default durability: no fsync per commit. A sync of the WAL before the sync of the store is the first candidate. Name the alternative you rejected and why.
4. A deterministic regression test without LazyFS: build the state "row version in the store, frame missing in the WAL" with the existing seams, reopen, read, commit more, read again. Say why it is red on the old code. Then the power-loss scenario must be right as it is; do not relax it.

**Documents.** `CHANGELOG.md`; `KNOWN_LIMITATIONS.md` if something stays. `guide/02-durability.md` in both languages only if a promise changes.

Your files: `crates/storage/shamir-tx`, `crates/storage/shamir-wal`, `crates/engine/shamir-engine-tx`, `crates/engine/shamir-engine-repo`, their tests, the harness in `crates/devtools/shamir-e2e/examples/power_loss`. Another branch changes the creation of directories (`durability_access.rs` near 145, `segment_set.rs` near 217): stay away from those lines.
