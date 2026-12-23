# 456 - SW2: Rust client side of the numeric subscription path - strict expected-slot reader, mux push demux, typed public inner data, readers first with network emission OFF (tasks #2029 #2028)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `sw2-rust-client-subs-2210`, based on `sw1-subscription-wire-2210` (which sits on `batch-m-2210`, the second wire batch, plus the research report). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-sub-push.md` (in your worktree), all of it; your lane is **lane 2** of its section 5 (ranked implementation briefs), verbatim there; sections 1-4 are the evidence and the contract. The shared Rust wire contract you consume was delivered by lane 1 (SW1) and is on your base: `crates/query/shamir-query-types/src/ops/subscription_wire/**` (read its module doc and its `tests/` first: public names `SubscriptionResultValue`, `SubscribeGrant`, `UnsubscribeGrant`, `decode_grant`, `check_grant`, `ExpectedGrant`, `GrantSlot`, `CheckedGrant`, `SubscriptionData`, `decode_subscription_data`, `SubscriptionPush`, `PushKind`, `decode_push`, `SubscriptionWireError`). Do not edit that folder; if you find a defect or a missing entry point in it, report the exact file/line/counterexample (the orchestrator routes it).

Deliver, per lane 2 of the report (write set exactly as listed there: the client mux reader and its hostile tests, the client subscription registry/handle, ONLY the subscription hooks in `crates/client/shamir-client/src/client/api/request.rs` / `request/execute.rs` and `api/codec.rs`; for the napi addon only the small grant-only named projection hook in `crates/client/shamir-client-node/src/client.rs` if needed to keep the old Buffer, keeping the validated typed id until that boundary):
1. Install the strict expected-slot reader from lane 1 for subscribe/unsubscribe aliases BEFORE general DB projection: correlate the actual request op/alias/path with the returned slot and the request and reply codec, never the last reply's codec; numeric success requires the typed grant; a lookalike grant in ordinary data, a Direct numeric-slot substitute, wrong tag, count mismatch, both sub+error, duplicate alias/sub, negative or imprecise id are refused; whole-request DB errors stay DB errors. Cover BOTH raw `res` decode return paths. Do not invent a public Rust Tx API.
2. Mux demux: validate the raw outer push bytes before the named demux (classify once: nonempty map whose first key is an unsigned integer = numeric push root; a string-keyed map = checked named push OR an ordinary named response; no "try numeric then named", no generic map normalization first), route every control kind by exact sub id, preserve the original bin and the outer format, keep early-push FIFO and the existing limits (live 256, early 256 per sub / 1,024 total, drop-new, stale-handle-safe drop, terminal drain), expose an additive typed inner decoder over the raw data (existing `Vec<u8>` callers keep working), honor `Gap` then `Closed` ordering (a terminal signal must not erase an already queued Gap).
3. Keep every legacy API and every named behavior byte-identical; numeric emission by the client for subscriptions stays OFF (no new request opt-in in this lane); never retry a write because a reply failed to decode.

Oracles (all in `crates/client/shamir-client/src/**/tests` next to the neighbours, using the lane-1 literal vectors by name and real assembled reader/registry): two subs plus a pending rid, pre-ack Event/Ready, equal-seq Gap/Closed, terminal control without a following Closed, invalid / over-limit / mixed / trailing-byte frames; assert no lost Gap, no mistaken response, no hang, no residue; the two projections as separate tests (numeric u64 access vs exact named local bytes at the napi boundary, including the high-id cast as a legacy fixture).

## Hard constraints

- Do NOT touch `shamir-connect`, any manifest, any dependency or version, handshake, the follower/transport crates, shell, server, TypeScript, the scanner/ledger/snapshot/vectors (lane 6 owns the registry), or lane 1's folder. No new crate edge (the plan needs none; if you believe one is needed, stop and report).
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself, untracked included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening beyond what the neighbouring tests already use.
- Every expected byte string comes from lane 1's literals or a derivation you check field by field with a throwaway standard-library `python -I` script; never typed by eye.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files; throwaway standard-library Python. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run, no git mutation. Re-read every changed file for undefined names, imports, privacy, unused items, module paths, `cfg(test)` gating, and that every new file is wired into its `mod.rs`.

## Report (at most fifteen lines)

What changed (files, line counts); each oracle and what breaks it; defects found in lane 1's folder; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate (expected `shamir-query-types shamir-client shamir-client-node` type-check); what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
