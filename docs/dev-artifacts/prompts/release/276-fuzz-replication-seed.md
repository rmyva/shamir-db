# 276 - FUZZ-UNTRUSTED-INPUT (task #2132, stage D of 0.1.0): hostile-input tests for the replication seed install reader: the replica side that receives a seed stream and event bodies from a primary and writes them into its own storage

Strategy: one rush executor per decoder, each in its own worktree and branch `fuzz-seed-2132`, one lane of seven. This lane's scope is new test files under the existing seed test folder of `shamir-engine` (a NEW subfolder `hostile_input/` if the folder is at the 7-entry limit; count first). Sibling lanes in other worktrees, do not touch their scopes: the other fuzz lanes (root decoder, transport and handshake, WAL, backup manifest, logical dump, TypeScript, WASM admission, record codec, index snapshot) and the C4k TypeScript round. The base of this branch is `origin/master`.

## Why

The server accepts bytes from the network before authentication and reads artifacts from disk (WAL, backups, dumps). The repository has no fuzz target and no property test for any parser of untrusted bytes (the audit of 2026-12-04). A decoder must never panic, hang or allocate beyond its declared limit on hostile input, and decode(encode(x)) must give back x. Adding a fuzz tool or a new dependency is the owner's decision, so this lane builds the same evidence with deterministic tests that run in the ordinary CI.

## Decoder under test

the replication seed install reader: the replica side that receives a seed stream and event bodies from a primary and writes them into its own storage. Code: `crates/engine/shamir-engine/src/repo/instance/seed/` (the install pipeline: `install/inventory.rs`, `install/writer.rs` and the stream reader) and `crates/engine/shamir-engine-repo/src/seed/install/` (receipt), plus the replication request and response bodies of `crates/query/shamir-query-types/src/admin/types/repl/` only as READ-ONLY context (the Rust root decoder lane owns that crate's tests).

Seeds: a valid seed produced by the crate's own seed exporter in the existing seed tests (reuse their fixture helpers). Mutations beyond the generic ones: an inventory that declares more tables or rows than the stream contains, a table name with path separators and `..`, a record frame whose length lies, keys out of strictly increasing order and duplicated keys (the exporter requires strictly increasing keys, so the installer must refuse anything else), a receipt that does not match the installed data, a stream cut at every frame boundary (the install must leave NO partially installed repository visible: check after every refusal). The properties are the same: typed refusal, no panic, no hang, bounded allocation.

## What to build (test code only)

Deterministic hostile-input tests for this decoder:
1. Seeds from valid inputs: derive every seed from the crate's own public encoder or an existing fixture helper. NEVER type a hex literal by hand (hand-typed hex has been wrong in every earlier lane: wrong length bytes, a missing `ff`); where a literal is unavoidable, compute it in the test from named parts.
2. Mutations, all deterministic, with a small xorshift PRNG written in the test file with fixed seeds (no external crate): every proper prefix of every seed; a single-byte replacement by 00, ff, 7f and 80 at every offset (stride for seeds above 512 bytes); inflated length and count fields where the format has them (the maximum, one above the documented cap, `u32::MAX`, `u64::MAX`, zero); deep nesting where the format nests; N pseudo-random byte strings. Choose N so that the whole test binary adds about 5 seconds in a debug build (count the cases in your report).
3. Properties for every case: (a) no panic (catch the unwind and report the case); (b) the result is `Ok` or a typed error, never a hang: every case is time-checked and a case above 2 seconds fails with its name; (c) allocation bound: a test-only counting global allocator in the test binary (std only: it wraps `System` and tracks peak live bytes per case) proves a hostile declared length does not make the decoder allocate more than the documented cap (find the cap constant, cite its file and line; if there is NO cap the test records the observed peak and your report says "no cap"); (d) round trip: decode(encode(x)) equals x for every valid seed, and encode(decode(bytes)) equals bytes where the encoder is canonical.
4. A failing case prints its name, the offset, the byte and the input as hex (at most 128 bytes), so the CI log alone names the input.

## Acceptance (observed in CI, never run locally)

Formatting, clippy `-D warnings` of the crate and the layout check pass. The report lists: the seeds and their source, the number of cases per property, the cap constants found, and every code path you can SEE from reading that would panic, hang or over-allocate on hostile input (file and line). Suspected defects are findings: keep the test as the oracle (a red CI is the evidence), do NOT weaken a test, do NOT fix production code in this lane.

## Out of scope, do NOT touch

Production code (even to fix a finding), `Cargo.toml`, dependencies, dev-dependencies and features (no new dependency of any kind: if you believe one is needed, say so in the report), workflows, documents, other crates, `CHANGELOG.md`, versions.

## Time bound

One run. Read the encoder, the decoder and one existing test first, then write; write the report as soon as the gates are in.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-engine` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-engine --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> ffceb826a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
