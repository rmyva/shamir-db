# 433 - one shared gated entry for database replies, depth 256 (#2216)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `oq2-resp-gate-2210`, based on upstream master (which already carries the fuzz tail) plus the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

A research lane settled this question with ONE decision and the exact lane scope: read `docs/dev-artifacts/reports/2026-12-10-open-questions.md` in your worktree, section "2. #2216", before you start (the report file is the authority for citations; the section is summarized here).

Finding: the response decoders (`DbResponse`, `Value`) do not bound nesting, so a hostile server reply could exhaust the client stack. The Rust client already scans application reply bytes first on some paths, but there is no single reusable *peer-byte* entry, so a caller can forget the pre-check. The existing 4,096-level probe in the fuzz tests calls the bare `wire_decode::<DbResponse>` / `rmp_serde::from_slice` and accepts either outcome, so it proves nothing.

## Work

1. Add a `decode_db_response` entry in `crates/query/shamir-query-types/src/wire/preflight/`. Group reply encode and decode under `reply/{mod.rs,encode.rs,decode.rs}` in place of the existing `reply_encode.rs`; keep the old encode exports and the old module path working through `preflight/mod.rs`. Respect the layout limit (at most 7 entries per folder, at most 1000 lines per file): check the folder before adding.
2. The entry returns the decoded response and the codec, or a typed refusal. It classifies the body once, walks the COMPLETE body once with `MAX_RAW_WIRE_DEPTH` (= 256, owned by `raw_cursor.rs`; use that constant, never a copy) BEFORE any recursive decode or tag-value inspection, then uses the selected decoder. Keep named string-`kind` validation, sniff-failure handling, exact consumption (trailing bytes refused) and no fallback from numeric to named. The generic strict decoder for other peer protocols is not a substitute and must not be changed.
3. Delegate the client to it: `crates/client/shamir-client/src/client/api/codec.rs` and `crates/client/shamir-client/src/error.rs` (the named and sniff-failure paths), so the native/session replies (`client/api/request.rs`) and the token HTTP success and DB error extraction (`client/transport/token/status.rs`) all go through the one entry. Preserve `ClientError::Decode` and the existing HTTP status mapping. Callers must not need to remember a separate pre-check. The mux envelope carries opaque body bytes: scanning the outer envelope does not validate the inner reply, so the gate belongs on the inner body.
4. Retarget the branch-only probe idea to the shared entry: no new bare-decoder probe.

## Tests (CI oracles)

- Extend `crates/client/shamir-client/src/tests/auth/strict_reply_tests.rs` and `crates/query/shamir-query-types/tests/strict_body_tests.rs` (another lane edits `strict_body_tests.rs` for the request side; add your cases as a separate block or a separate file in the same folder so the two merge cleanly, and respect the entry limit of the folder).
- Keep valid named and numeric controls at exactly depth 256, wrapper-aware 257 refusals (the typed depth refusal, not an unrelated serde error), trailing-byte refusals and wrong-kind controls.
- For the extreme case (a 100,000-level reply) run each codec through the shared boundary AND the client adapter in a CHILD PROCESS on ordinary CI stack settings: the parent re-executes the exact child test (see the pattern in `crates/engine/shamir-engine/tests/crash_recovery.rs`, around the re-exec of an exact child test). Use a flat byte fixture (repeat the opening bytes in a `Vec<u8>`), never a recursively constructed or dropped `Value`. The parent requires a completion marker for the selected case, a typed depth refusal and normal exit; timeout, signal or abort, zero tests selected, or an unrelated serde error fails. Bound the child lifetime and reap it. `catch_unwind`, a larger worker stack, and accepting either outcome do not count as proof.
- Each oracle you write must fail when the behavior it pins is broken; a test that cannot fail is not delivered. Tests go in `tests/` folders per CLAUDE.md, no inline `#[cfg(test)] mod`. A test binary holds one `#[global_allocator]`: never add a second one.

## Do not touch

`shamir-types` generic `Deserialize`, generic `wire_decode`, encoding, protocol IDs, push and handshake schemas, JS libraries, stack sizes, Cargo manifests and locks. This is a Rust `DbResponse` conclusion, not an audit of every outer envelope, embedded binary payload, or the independent TypeScript decoder. Do not edit the request-side depth gates (another lane owns them).

## Hard constraints

- No dependency or version change (no crate, npm package, action, tool or image pin), no tag or release, no wire-ID, handshake, codec-negotiation or on-disk change. Where the work seems to need one, say so in the report and stop that part.
- Where a test that already exists pins the OLD behavior, turn it into the new oracle and say so; never delete a case or weaken an assertion silently.
- No machine paths in any file you write.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for the crates you name), no npm, no test run, no git mutation (the orchestrator commits). Re-read every changed file at the end for imports, privacy, unused items, module paths and `cfg(test)` gating, because CI cannot show them early.

## Report (at most fifteen lines)

What changed (files, line counts); each CI oracle and what breaks it; deviations from the decision with evidence; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-query-types shamir-client.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
