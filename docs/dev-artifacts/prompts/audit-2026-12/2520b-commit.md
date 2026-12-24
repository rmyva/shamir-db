# #2532 Commit path and byte budget

Read `00-common.md` first. Report: `20261224-072638-group-4-performance-audit.md`, items K, S, X and the "background" part of T (a repository wakes every 50 ms without work).

Order (one repair after the other; stop and report rather than leave one half done):

1. K: every commit writes two markers under one mutex per repository and the client waits for it. Find out first what each marker is for: every reader of it on open, in recovery, in replication and in backup. Then write them once per drain pass from an atomic maximum. A marker must never be ahead of what is durable, and a crash at any point between commit and drain pass must recover to the same state. If a reader needs the marker before the reply, say which one and stop there.
2. S: `execute` reserves the client's whole `max_result_size` out of the shared budget before it runs, so about 25 batches exclude all others. Reserve little and grow with what is produced. Requests that each hold a part and wait for more must not wait for each other: growth never waits without a bound, and it fails with the present typed error. The response budget got a wait limit in #2511; keep it.
3. T, background only: an idle repository does not wake 20 times a second. A wake-up must not be lost: name the order of "publish" and "sleep" that proves it.
4. X: the uniqueness lock of the table and the `commit_lock` are held while the journal is synced. Analysis first: which reader or writer relies on the lock until the record is durable (unique values, foreign keys, row locks of #2510). Change it only if you can write down why no two commits can take one unique value and no reference can be lost, also after a crash. Otherwise deliver the analysis in your final message and leave the code.

Your files: `crates/engine/shamir-engine-tx`, `crates/storage/shamir-tx`, `crates/storage/shamir-wal`, `crates/server/shamir-server/src/engine/db_handler/repo_admin` and the budget code of the server. Not yours: `shamir-engine-table/src/read`, the clients. `loom` models exist for the gate: extend them when you change an ordering; pinned orderings live in `.rust-guard/atomic_orderings.toml`.

Tests count work, not time: marker writes per N commits, budget held by N idle requests, wake-ups of an idle repository through a counter. Crash tests use the existing crash seams.
