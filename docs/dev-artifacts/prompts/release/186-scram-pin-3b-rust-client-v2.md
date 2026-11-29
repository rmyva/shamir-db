# 186 — SCRAM-PIN-3b: the Rust client speaks handshake v2 (task #2043)

Strategy: one rush executor session on branch `scram-pin-3b`, forked from `scram-pin-3a` (the stack `scram-pin-1` core, `scram-pin-2` dual-version server, `scram-pin-3a` fixture migration plus the shared v2 test client; all CI green). Scope siblings running in parallel in OTHER worktrees: the wire dictionary codec (`shamir-query-types`), the logical import publication sync (`shamir-server` logical import stage) and PORTABLE-DB-NAMES (database name rules): do not touch them. The TypeScript client stays on v1 until step 4b.

## Goal and why

Owner decision 2026-11-26 (task #1988, before the first release): a client must verify the server identity BEFORE it spends Argon2id work and BEFORE it sends a SCRAM proof, on every transport, so a rogue endpoint learns nothing from the password. The normative design is `docs/dev-artifacts/design/scram-pin-order.md`; this step is row 3b of its section 7 and the rows marked 3b in its section 5 (the full inventory of call sites). The server already speaks BOTH versions (step 2): a v1 hello gets the old 6-element challenge, a v2 hello the 9-element challenge that carries the identity key, its signature and the rotation chain. After this step the production Rust client sends v2.

## What must be true afterwards (acceptance, observed in CI, never run locally)

1. The Rust client sends a v2 hello (the version is a PARAMETER of `auth_init`, one explicit value feeds the hello AND the transcript builders, design 4.5), accepts only the normative 9-element challenge through the marker-aware layout validator of design 4.1 (items 1-8; every refusal is the typed `ChallengeLayout` or `HandshakeVersionMismatch` error), and rejects a v1 challenge for a v2 hello and the reverse.
2. The pin or chain check runs BEFORE Argon2id and BEFORE the proof is built (in `run_scram`, between the places the design names), for a configured pin AND for the TOFU path (design 3.2 and 6.6: with no pin the challenge key stays private to the handshake, the first key is captured only after the whole identity check passes). A rogue server fixture (bad signature, wrong key, broken chain, layout violation) receives NO application bytes derived from the password and the client reports the typed error.
3. Continuity: for EVERY v2 handshake the challenge key is compared with the `auth_ok` server key BEFORE the recovery parsing; a mismatch is a terminal continuity failure, not a branch of the rotation recovery; the existing rotation recovery of `auth_ok` stays for the genuine rotation case.
4. The shell (`shamir-server` `shell/connect/scram.rs`) maps `HandshakeVersionMismatch` and `ChallengeLayout` explicitly (today only `UnsupportedVersion` is mapped; an unmapped variant would show as a generic authentication error); the mapping of `IdentityRotationPending` to a hard refusal stays.
5. Oracles of design section 6: 6.1 (rogue server: no byte after the challenge), 6.2 (N1-N8 negative challenge pairs with exactly one expected outcome per row, P1), 6.3 (rotation: positive plus three negatives), 6.6 (TOFU capture bound to the challenge key), the continuity oracle, and the byte oracle of the transport. Reuse the shared v2 test client of `shamir-scram-test-support` and the fixtures migrated in 3a; do not duplicate them.
6. Production v2 SUCCESS is shown end to end on every Rust path: TCP, IPC, WS, the Node binding path (`shamir-client-node` needs no call-site change: the pin flows through `core_opts.trusted_pin`; verify by the e2e that boots a server), and the admin shell. Existing v1-accepting tests that must keep passing against the dual-version server stay green; a test that exercised the old default v1 client now states its version explicitly (3a already did this).

## Scope

In: `crates/client/shamir-client/src/client/handshake/{scram.rs,wire.rs,auth_ok.rs}`, `crates/net/shamir-connect/src/client/{handshake.rs,rotation.rs}` and its tests and vectors, `crates/server/shamir-server/shell/connect/scram.rs`, the tests and e2e of `shamir-client`, `shamir-connect`, `shamir-server`, `shamir-e2e`, `shamir-scram-test-support` (additive only), and the documents the design table assigns to step 3 (none: specifications and guides belong to step 5).

Out: the TypeScript client, the server handshake (`shamir-sync`, `shamir-connect/server`) except what a test needs read-only, the transport crates (no change; e2e only), specifications and guides, `version.rs` (the server keeps `SUPPORTED = [1, 2]`), anything named in the sibling scopes above.

## Constraints

- master must stay interoperable after this step: the dual-version server serves the TS v1 client and the new v2 Rust client at once. No test may rely on the removed v1 default of the Rust client without stating it.
- No new dependency without a one-line reason in the report. No visibility widening of an existing item; new `pub` items only where a crate boundary forces them, with a doc line.
- Layout: at most 1000 lines per file and 7 entries per folder; new logic in new files, one primary item per file.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p <crate>` (write) for every crate you touched and ONE `cargo clippy -p <crate> --all-targets -j 1 -- -D warnings` per crate (at least `shamir-connect`, `shamir-client`, `shamir-server`, `shamir-e2e`, `shamir-scram-test-support`; add every crate whose call sites you changed), `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed per acceptance item (file and line), the real gate outputs, which oracle covers each item, what is NOT done and why. A claim you did not observe is not a result.
