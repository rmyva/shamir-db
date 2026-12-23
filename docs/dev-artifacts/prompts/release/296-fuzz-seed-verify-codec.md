# 296 - FUZZ-SEED-VERIFY-CODEC (task #2160, follow-up of #2132 / #2143): hostile-input tests for untrusted bytes

Strategy: one rush executor, own worktree and branch `fuzz-seedverify-2160`, based on `master`. Scope (only these paths): `crates/server/shamir-sync/src/sync/replication_seed/verify` (`verifier.rs`) and `crates/server/shamir-sync/src/sync/replication_seed/artifact/encoding` (`codec.rs` `decode` and `referenced`, `record_shape.rs`, `validate_lengths.rs`), plus a NEW test folder `crates/server/shamir-sync/src/sync/replication_seed/tests/hostile_input/` (the folder `replication_seed/tests` already has 5 entries: do NOT edit its existing files, add the new folder and wire it with one line in its `mod.rs`). Sibling lanes (do not touch their scopes): the seed frame reader and installer lane (`fuzz-seed-2132`, `replication_seed/install/tests`, engine `seed/install`), the logical dump canonical decoder (`fuzz-dump-2132`, `canonical.rs`, `canonical_lengths.rs`, `logical_dump`), the follower decoders (`fuzz-follower-2158`), the format stamp (#2151).

## Why

The inventory report `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md` (branch `research-untrusted-inventory-2143`; read it with `git show research-untrusted-inventory-2143:docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`; its path abbreviations such as `B/`, `S/`, `P/` are defined in its notation section and its coverage key lists which lanes already exist), rows `sync` `S/verify/verifier.rs:21` `verify` (seed directory, MessagePack manifest, schema, framed rows; directory walk depth at most 2 and at most 1,000,000 entries), `S/artifact/encoding/codec.rs:22` `decode<T>` (length preflight, typed rmp, trailing bytes refused), `codec.rs:41` `referenced` (per-record shape then `InnerValue` decode, at most 16 MiB) and `S/artifact/encoding/record_shape.rs:13` `RecordShape::deserialize` (recursive rmp visitor, sequence and map at most 65,536, duplicate ids refused), with `S` = `crates/server/shamir-sync/src/sync/replication_seed`, are listed as uncovered parsers of untrusted bytes (lane `U`). Read that section first; verify its file and line citations in the code before you rely on them, and check the coverage key before you write a test for a row that an existing lane already covers.

## What to build

These are artifacts read from a directory a peer or an operator supplied: the bytes may be damaged or hostile. Seeds come ONLY from the crate's own writers/encoders (produce a real value through the crate's public or crate-visible path into a temporary directory or an in-memory buffer, then read the bytes back). Oracles common to this lane: a damaged input yields a typed error and never a panic, a hang, an unbounded allocation or a silently different value; a declared count or length is checked against the remaining bytes BEFORE reserving memory; a reader that ignores trailing bytes or has no checksum is reported as a finding with file and line, never silently accepted in the test; after a refusal the input is unchanged (the verifier is read-only).

Seeds: a real seed directory produced by the crate's own exporter and artifact writer (one small table with a few rows and a schema), and the artifacts of `artifact_writer.rs` and the codec encoders. Oracles specific to this surface: `verify` on every proper prefix and every single-byte replacement of the manifest and of each row file returns a typed `SeedError` (assert WHICH class) and never reports success for a damaged artifact; a declared length or count above the remaining bytes is refused before allocation; nesting at depth 64 and above is refused, and a record nested 10,000 levels deep built by repetition terminates with a typed refusal through `referenced`; a sequence or map of 65,537 members is refused; a duplicate shape id is refused; `decode` refuses trailing bytes (assert it); a directory tree deeper than 2, an unexpected extra file, a missing manifest, an empty directory and a symlink out of the root are each refused or documented (assert which); `verify` never reads outside the root and never modifies it (compare a listing and the bytes before and after).

## Properties for every case (test code only, std only, deterministic)

1. A test-only xorshift PRNG with fixed seeds written in the test folder; no new dependency and no `cargo-fuzz`.
2. Seeds come ONLY from a producer in the lane's own crate (the real encoder, builder or fixture of that crate); NEVER hand-typed hex or byte literals (hand-typed bytes were wrong in every earlier lane). Start the suite with an accepted-seed control: `decode(encode(x)) == x` compared as DECODED VALUES, plus bytes where the encoder is canonical.
3. Mutations of every accept seed: the EMPTY prefix and every proper prefix; a single-byte replacement by 00, ff, 7f, 80 at every offset (stride above 512 bytes); inflated declared lengths and counts rewritten by PARSING the real header (the maximum the field allows, one above what the buffer holds, `u32::MAX`), not by scanning raw bytes; nesting beyond the documented bound built by repetition; N pseudo-random byte strings. Choose N so the new tests add about 5 seconds.
4. Every case ASSERTS its outcome: a typed refusal (check the error kind) or `Ok` whose decoded value is compared with what the seed says. A discarded result is a defect of the test.
5. Termination: each case runs under a 2-second watchdog whose expiry fails the test with the case name and the input as hex (at most 128 bytes); say plainly that a CPU loop that never awaits cannot be preempted by it.
6. Allocation: grep for an existing `#[global_allocator]` in the test binary first and report what you found. Never add a second one. If none exists, use a counting allocator that counts ONLY on the thread that armed a thread-local flag around one synchronous case (so parallel tests cannot disturb it); otherwise assert instead that the documented cap is enforced BEFORE allocation, citing the constant with file and line.
7. State after a refusal: nothing was published, no reservation leaked, a state machine did not advance (assert it through the crate's own observable state).
8. A failing case prints its name, offset, byte and the input as hex (at most 128 bytes) in the assertion message.
9. Suspected production defects are findings: keep the test as the oracle (a red CI is the evidence), do NOT weaken it and do NOT change production code; list each with file and line.

## Mistakes that earlier lanes made (executors cannot compile; read every file once for these classes)

* `clippy.toml` bans `std::collections::HashMap`/`HashSet` and `HashMap::new`: use `shamir_collections::TFxMap`/`TMap` with `::default()`. No new `#[allow]`. All `use` at the top of the file, none inside a function. No unused function, import or fixture helper (dead code fails `-D warnings`). A misplaced `.unwrap()` (`f.unwrap()(x)` instead of `f(x).unwrap()`). A `[a(), b()]` array of two different types. An import path that does not exist (read the real path in the crate before using it). A hand-computed byte offset of a layout (compute it from the encoder, never pin an offset by arithmetic). A "flip" that does not change the byte (skip it). `tokio::time::timeout(..)` built outside the runtime context: build it inside `block_on(async { .. })`. Deep nesting of 1024 levels needs a bigger thread stack (use `thread::Builder::stack_size` of 32 MiB for decode workers), but depth far beyond the bound must be refused by the decoder's own limit.
* Layout: at most 7 entries per folder, at most 1000 lines per file, one primary item per file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`. Count the entries of every folder you add a file to FIRST; use a new subfolder `hostile_input/` when full. `scripts/ci/check_layout.py` ignores untracked files: list the untracked files you added in the report.

## Acceptance (observed in CI, never run locally)

The crate's `cargo test` jobs pass in CI except the cases you deliberately keep as red oracles for suspected production defects (each listed in the report with file and line). The report lists the number of cases per property, the cap constants found with file and line, and every path you can see that would panic, hang, recurse without a bound or over-allocate.

## Out of scope, do NOT touch

Production code, `Cargo.toml` (no new dependency: if the crate lacks a dev-dependency you need, say so in the report instead), lockfiles, workflows, documents, versions, `CHANGELOG.md`, any file outside the scope paths above.

## Time bound

One run. Read the inventory section, the crate's existing tests and the production entry points first, then write.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-sync` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-sync --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> ffceb826a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
