# 299 - FUZZ-TOKEN-GRAMMAR (task #2163, follow-up of #2132 / #2143): hostile-input tests for untrusted bytes

Strategy: one rush executor, own worktree and branch `fuzz-tokengrammar-2163`, based on `master`. Scope (only these paths): `crates/net/shamir-connect/src/server/auth/token/format.rs` (`parse_token`, `TokenId::from_b64`) and `crates/net/shamir-connect/src/common/user/username.rs` (`Username::from_raw`), plus NEW test folders (count the entries first: `server/auth/token` holds 6 entries, so a `tests/` subfolder there is the 7th; use a `hostile_input/` subfolder of the crate's existing test folders when full; the existing integration test `tests/auth/fuzz_connect.rs` belongs to another lane: do NOT edit it). Sibling lanes (do not touch their scopes): the connect handshake and ticket lane (`fuzz-conn`, ticket reader and the four envelope decoders), the HTTP login wire reader (`fuzz-login-2146`), the REST gate lane (`fuzz-wsupgrade-2162`, `bearer`), the security stores (`fuzz-secstores-2155`).

## Why

The inventory report `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md` (branch `research-untrusted-inventory-2143`; read it with `git show research-untrusted-inventory-2143:docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`; its path abbreviations such as `B/`, `S/`, `P/` are defined in its notation section and its coverage key lists which lanes already exist), rows `connect` `src/server/auth/token/format.rs:85` `parse_token` (hand grammar plus base64url; exact `TOKEN_LEN` 71 checked BEFORE slicing; segment widths at `:10-14`), `format.rs:28` `TokenId::from_b64` (exactly 22 characters decoded into 16 bytes at `:29-35`) and `src/common/user/username.rs:37` `Username::from_raw` (PRECIS username; cap on the mapped bytes at `:53`; this is not a cap on all normalization work). These run BEFORE authentication on an anonymous network string, are listed as uncovered parsers of untrusted bytes (lane `U`). Read that section first; verify its file and line citations in the code before you rely on them, and check the coverage key before you write a test for a row that an existing lane already covers.

## What to build

These bytes come from a PEER (a server the client dialed, or an anonymous network client before authentication). The adversary controls every byte. Seeds come ONLY from the crate's own producers/encoders (the encoder of the same crate, or a typed value serialized the way the real peer does). Oracles common to this lane: every mutation (empty input, every proper prefix, every single-byte replacement over a small value, inflated declared lengths and counts rewritten by parsing the real header, trailing bytes, nesting of depth 10,000 built by repetition) ends in a typed refusal or a documented Ok, TERMINATES, and never panics or allocates in proportion to a declared length before checking the remaining bytes; an accepted mutated input must decode to a value that is either equal to the seed's value or reported as a finding (a parser that accepts two different byte strings for the same value, or ignores trailing bytes, is a finding with file and line, kept as a red oracle test).

Seeds: a real token minted by the crate's own minting path (find the encoder that writes the 71-byte text; mint a token for a fixed id) and real usernames of several scripts. Oracles specific to this surface: `parse_token` refuses every length other than 71, every proper prefix, every single-byte replacement that leaves the base64url alphabet (padding, `+`, `/`, whitespace, NUL, non-UTF-8 bytes), with a typed `TokenParseError` and without a panic; for every single-byte replacement INSIDE the alphabet, an accepted token must re-encode to exactly the same text (a canonical-form check: 22 base64 characters carry 132 bits for a 128-bit id, so a last character with non-zero spare bits that is accepted gives TWO texts for one id, a finding to keep as a red oracle with file and line); `TokenId::from_b64` refuses 21 and 23 characters and the same non-canonical last character; `Username::from_raw` refuses the empty string, control characters, characters PRECIS disallows and an input whose mapped form exceeds 255 bytes, returns a canonical form that is idempotent (`from_raw` of the canonical text yields the same text), maps case variants to one canonical value, terminates for an input of 100,000 characters and for a normalization expansion bomb (characters whose compatibility mapping expands, repeated), and never produces two different canonical forms for the same raw string.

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

`cd <WORKTREE> && ` then `cargo fmt -p shamir-connect` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-connect --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> ffceb826a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
