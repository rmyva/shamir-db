# 180 — SCRAM-PIN step 3a: Rust fixtures behind the two-version server (task #2050)

Strategy: one rush executor session on branch `scram-pin-3a` (forked from `scram-pin-2`). Scope siblings running in parallel in OTHER worktrees: task #2051 (TypeScript fixtures, branch `scram-pin-4a`): do not touch any `.ts` file or the TypeScript client; task #2060 (wire dictionary codec) edits `shamir-query-types` only; task #2054 (database names) edits `shamir-db` catalog code only.

## Goal and why

The server already speaks TWO handshake versions (step 2, branch `scram-pin-2`: a v1 hello gets the old 6-element challenge, a v2 hello the 9-element one). Before the production Rust client flips to v2 (step 3b, a later task), every Rust TEST fixture that plays a client or a server peer by hand must choose its version EXPLICITLY, so that the flip changes only production. This is design `docs/dev-artifacts/design/scram-pin-order.md` section 7, row "3a" (read sections 4.1 and 4.5 for the exact 9-element layout and the version in the transcript). **No change of production code**, and the default hello version stays 1.

## Acceptance (observed in CI, never run locally)

1. Every raw test peer, KDF peer and `auth_ok` peer of `shamir-client` (`crates/client/shamir-client/src/tests/auth/kdf_rejection_tests.rs` about lines 65-86, `auth_ok_hints_tests.rs` about lines 145-173), the Rust call of `run_scram` in `tests/wire/scram_binding_tests.rs` (about line 186) and the `handshake_e2e*` harnesses (crates `shamir-client`, `shamir-connect`, `shamir-e2e`) states explicitly whether it speaks v1 or the 9-element v2. Find ALL such fixtures by searching for `ServerChallenge`, `ChallengeView`, `run_scram`, the version constants and six-element challenge literals; the report lists what you changed and what you left alone with the reason.
2. The existing suite stays green: every existing test keeps meaning what it meant (v1), now written explicitly.
3. A handful of NEW v2 peer tests (not one per fixture): the test-only v2 client completes a full exchange against the step-2 server on the real transports the existing e2e harnesses use, and a v2 hello against a layout the server must refuse is refused observably. Reuse the test-only v2 client that step 2 already has; do not write a second one.
4. `cargo check` and `clippy` pass for `shamir-connect`, `shamir-client`, `shamir-e2e` and every other crate where you changed a test literal.

## Out of scope, do NOT touch

Any production file (`src/` outside `tests/` and `#[cfg(test)]` helpers), the server, the TypeScript client and its tests, specs and guides, the version constants, `SUPPORTED`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran `scripts/test.sh` in a previous round had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p <crate>` (write) and ONE `cargo clippy -p <crate> --all-targets -j 1 -- -D warnings` for every Rust crate you touched, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (ten lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result.
