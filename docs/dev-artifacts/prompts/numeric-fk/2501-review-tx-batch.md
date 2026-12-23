# Brief 2501: independent review of "a refused batch cannot be half committed"

Task #2491. Agent type: `sm`. Read only, in worktree `tx-batch-2500`, branch of the same name.

Subject: the last code commit (`git log --oneline -3`, `git show`). Author's brief: `2500-failed-batch-in-tx.md`. You did not write it; assume nothing in it is right. Nothing was compiled or run: read for compile errors too.

Goal: after a refused batch, a commit never stores a part of it, and a transaction is not doomed without need.

1. Completeness of `stage_mark`: list every field of `TxContext` a batch can change that affects what a commit stores or publishes (staged records, index operations, unique reservations and releases, vectors, counters, changelog or subscription events, retention, interner overlay, validator and foreign-key state). Can one change while the mark stays equal: a removal compensated by an addition, a replaced entry, a cleared list, a write through a clone or a merged sub-batch, loop bodies and sub-batches with their own scope?
2. Every way to a commit: wire, embedded facade (all commit functions), direct engine commit, two-phase or replicated commit, a commit that races a running batch on the same handle, a batch cancelled or timed out while running, a resumed session, a reaper. Is the check made under the same lock as the commit?
3. Doomed without need: refusals that staged nothing, a batch whose operation was skipped, `on_conflict`, a write that failed its first check, an empty update, `abort_on_skip`. Do existing tests go on after a refused batch that staged something? Search the tests of all crates and clients and `tests/e2e`.
4. After the refusal: locks, unique reservations, tickets and the handle are released on rollback, on disconnect and on expiry, on the embedded path as well. No leak, no double release.
5. Clients: Rust `tx` scope (a refused commit: is the handle rolled back or leaked until it expires?), TypeScript `db.tx`, Node, shell. The caller sees the first error, not only `tx_rollback_only`.
6. The new fault code: every closed table, mirror and drift test in Rust, TypeScript, Node, the wire dictionary, vectors, documents.
7. Tests: does each fail without the change? What is missing?

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: every `cargo` command, `./scripts/test.sh`, `npm`, `tsc`, `vitest`, WASM builds, e2e and integration harnesses. If you believe a run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Read-only git is allowed. Edit no file. Do not start sub-agents. Never kill a process you did not start.

Report: one standalone message in English. Verdict first. Then findings by severity, each with file and line, the sequence that shows it, expected and actual, and how sure you are. Then what you checked without a finding, and what you did not read.
