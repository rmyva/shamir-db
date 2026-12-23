# Brief: PARITY-LANDING merge (task #2460) - join the client lanes with the integration branch

You work in the worktree `worktrees/parity-landing-2460`, branch `parity-landing-2460`. It starts at the integration branch (`bab8efbda`: new authorization, numeric wire, database REST, server gaps) with the session teardown lane and the security lows lane already merged. Three client lanes remain: `parity-ts-2442` (TypeScript), `parity-shell-2444` (shell), `parity-node-2443` (Node). All three branched from `52c2b4474`, before several integration changes.

The orchestrator starts each merge and leaves the conflict markers in the tree; you resolve them by editing files. The orchestrator commits and then tells you about the next merge. Do not run `git merge` yourself.

## Goal

The merged tree keeps everything both sides added. A conflict is never settled by dropping one side: where one side moved or split a file (`client.ts` into `client/api/*`, the Node `client.rs` into several files) and the other side changed it, port the change into the new place. After each merge, check the files git merged on its own for the same class of error: a call to a function the other side renamed, two copies of one method, an export or an action table that lists only one side, a count test.

Vector JSON conflicts: run `python -I $ARTIFACTS/orch/artifacts/vecmerge.py` at the worktree root; it also recomputes the TypeScript count tests.

## Checks

TypeScript and Node: `tsc` and `vitest` without a server are allowed, always under `capc 20`, in `crates/client/shamir-client-ts`. `node_modules` for this exists in the worktree `worktrees/numeric-fk-int-2210`; link or reuse it, do not install packages and do not change any version or lockfile. Every test failure you see is fixed, not reported as known. The Node binding tests that need the compiled native module are CI's job.

## Compile / build / test policy - MANDATORY, highest priority

Rust compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses against a server. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, and the TypeScript checks above. Because nothing compiles Rust here, read every Rust file you merge for imports, signatures and visibility before you report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: per conflicted file what each side had and how it is joined; the checks run with their results; what you could not verify.
