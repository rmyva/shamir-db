# 457 - SW3: both pure TypeScript subscription demuxes and one typed reader, readers first with numeric emission OFF (tasks #2030 #2029)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `sw3-ts-subs-demux-2210`, based on `sw1-subscription-wire-2210` (which sits on `batch-m-2210`, the second wire batch including the TypeScript C4m adapter lane, plus the research report). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-sub-push.md` (in your worktree), all of it; your lane is **lane 3** of its section 5, verbatim there. Sections 1-4 are the evidence and the contract (byte corpus in section 2, limits and failure semantics in section 3). The Rust literals that fix the bytes are in `crates/query/shamir-query-types/src/ops/subscription_wire/tests/**` (lane 1, on your base): read them and use the SAME byte strings as test inputs by copying each literal with a comment naming its source test (these are frozen oracles produced and cross-checked by another lane; never derive an expected byte string with the code under test, never type one by eye: decode each one you reuse with a throwaway standard-library `python -I` script first). The TypeScript adapter lanes for the reply IDs 0-8 of `QueryRecord` (`wn10`) and the public migration readers (`wn9`) are separate: do NOT edit `TW/adapters/impl/c4k/query-record.ts` or the schema-migration / changes-since readers.

Write set exactly as lane 3 lists it (path key `T` = `crates/client/shamir-client-ts/src`, `TW` = `T/core/support/wire-dict`): `T/core/client/{client.ts,db.ts,subscription-router.ts,subscription-handle.ts}` + their existing unit tests, `T/core/types/stream/subscribe.ts`, subscription integer parameters in `T/core/builders/{stream/subscribe.ts,write/batch.ts}`, `T/entry/{token-db.ts,ws/token-lifecycle.ts,ws/token-ws-client.ts,__tests__/token-ws-client.test.ts}`, `T/core/protocol/token/ws.ts`; NEW files `TW/adapters/impl/c4k/subscription/**` (typed grant / push / inner-data readers and their tests), and the subscription-specific context hook into `TW/adapters/impl/c4l/batch-response.ts`. No TypeScript generator or fixture ownership; no generated table edits (if you believe one must change, STOP and report).

Deliver (non-emitting readers first; live numeric sends are not wired yet):
1. Use the lane-1 literal vectors both directions with strict marker checks, not generic object-key coercion: strict readers for the numeric grant result value (tags 9 and 10 at the designated alias slot only), the outer push root (kinds Event 0, Gap 1, SlowConsumer 2, Ready 3, Closed 4) and the inner `SubscriptionData` union (Records 0, Keys 1, ReactiveSuccess 2, ReactiveError 3); every mandatory refusal of report section 2 ("mandatory refusals and controls"), including a wider unsigned marker ACCEPTED and a lookalike grant in ordinary data NOT registered.
2. Bind the immutable request alias/mode/profile at send; preserve the raw bin and expose a typed data decoder additively (existing `Uint8Array` callers keep working); fix both `runLive` lookalike grant readers; carry u64 sub ids as exact values (safe number or bigint, normalized identically in both routers, in `unsubscribe`, in the handle and in `from_version`), never `Number` collisions near 2^53.
3. Both demuxes (native client and token WS) classify raw post-auth bytes once; route by exact sub; native TS aggregate early cap 1,024 and live cap 256 (drop-new, overflow observable; if ordered delivery can no longer be proved terminate/reconcile the affected stream, do not fabricate a gap position); token early Gap then terminal must not lose the Gap; `clear` wakes waiters; no double registration while flushing a terminal early queue; unknown id has no rid: never purge another pending subscription's queue; retain public named builder shapes and transport-specific errors.
4. Tests: fake sockets with literal frames (malformed, mixed named/numeric, large, two pending rids, early flush before and after ack, failed ack, limits, disconnect), asserting typed results not just callback counts; routing-width oracle (sub 2^53+1, seq u64::MAX) with FIFO preserved.

## Hard constraints

- No build, no test, no npm/tsc/vitest/node run of tests. Local checks: reading, `python -I scripts/ci/check_layout.py`, throwaway stdlib decoding. Re-read every changed file for strict-TS errors the compiler would catch (indexed access, exhaustive switches, readonly arrays, ESM `.js` suffixes as the neighbours use them, no `any`, `bigint` literals and arithmetic mixing).
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself, untracked included), one primary export per file.
- No dependency or version change, no manifest edit. Public API additive only; named shapes unchanged; numeric emission OFF (no live numeric send, no request-side opt-in in this lane).

## Report (at most fifteen lines)

What changed (files, line counts); each oracle and what breaks it; defects found in files you may not edit (file, line, counterexample); the layout exit code; what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
