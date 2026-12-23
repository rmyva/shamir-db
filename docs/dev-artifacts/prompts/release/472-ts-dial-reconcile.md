# 472 - Reconcile the TypeScript numeric dial with the landed third wire batch (task #2271, BATCH-O first lane)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Worktree and branch `batch-o-2210`, based on `master` = `0f4bd0dec` (the third wire batch is LANDED). Two commits are already cherry-picked on top of it without a textual conflict: `c64c93aee`-equivalent (brief 470 under `docs/dev-artifacts/prompts/release/`) and the dial feature (`feat(client-ts): explicit numeric dial of the native and token WebSocket clients with request-scoped grant expectations`). Read brief `docs/dev-artifacts/prompts/release/470-ts-numeric-dial.md` first: it is the contract of the feature (explicit opt-in default Named, numeric request path through the existing root adapters, per-rid expected grants, checked grants only register handles).

## Why this lane exists

The dial was written against an EARLIER state of the third wire batch. After it, four TypeScript repair rounds changed the code it leans on (the typecheck repair of 61 errors, then 34, 14 and 3 vitest failures). A clean text merge proves nothing about types or behavior, and the CI compiler is the only compiler (`ts unit` decides, and it fails on the FIRST error class it meets). Your job is to prove by reading, and fix, every place where the dial no longer matches master.

Files the repair changed that the dial touches or imports (compare the dial's usage with the current definitions, not with memory): `core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts` (84 lines changed), `.../c4k/subscription/grant-slot.ts`, `grant.ts`, `data.ts`, `push.ts`, `.../c4k/seed-status-reply.ts`, `core/client/__tests__/subscription-router.test.ts`, `subscription-handle.test.ts`, `client.test.ts`, `entry/ws/token-lifecycle.ts` (the merge was automatic here, read the whole file), `entry/__tests__/token-ws-client.test.ts`, `core/protocol/token/__tests__/dispatch/token-ws-dispatch.test.ts`, `receipts/__tests__/typed-changes-since.test.ts`, `typed-reply-families.test.ts`, `support/wire-dict/__tests__/vectors.test.ts` and `ids/__tests__/ids-drift.test.ts`. Use `git diff 0b5a56d4c master -- crates/client/shamir-client-ts` (the lane base against master) to see exactly what the repairs changed.

## Do

1. Read the dial's own files in full: `core/client/client.ts`, `core/client/db.ts`, `core/protocol/token/options.ts`, `core/protocol/token/ws.ts`, `core/types/connection.ts`, `core/types/index.ts`, `entry/ws/token-lifecycle.ts`, `entry/ws/token-ws-client.ts`, `src/index.ts`, `.../c4k/subscription/grant-dial.ts` and the new test `src/__tests__/connection/numeric-dial.test.ts`.
2. For every import, call, type and exported name the dial uses from the repaired modules: check it against the CURRENT definition (name, signature, readonly/branded types such as `SubId`, optional versus required members, `.js` suffix of the relative path, count of `../` in JSON/vector paths by script). Fix the dial (and its test) where it drifted; the repaired modules are NOT yours to change (write set below).
3. Re-read the dial test against the repaired test conventions (shared vectors by name from `numeric_vectors.json`, no hand-typed hex, whole-value comparison with actual and expected printed, fake socket driving the PUBLIC path). Check each test against the production behavior as it is NOW (the repair changed what a legacy or unchecked grant does, what a handle holds and how ids normalize); fix the whole class, because the CI shows only the first failing assertion of a test.
4. Strict TypeScript: indexed access under `noUncheckedIndexedAccess`, exhaustive switches, readonly arrays, ESM `.js` suffixes, no `any`, no unused locals or parameters, no new lint violations.
5. Keep the public surface minimal and OWNER-visible: list every new export and the option name in the report (an owner decision on this surface is pending, do not widen it).

## Hard constraints

- Write set: the dial's own files (list above, the new `grant-dial.ts`, the new test) and new tests. Do NOT edit the wire-dict adapters, generated tables, vectors, the demux, push readers, any Rust, any manifest, dependency or version; report a needed change there instead.
- Layout: `core/client/client.ts` must stay at most 1000 lines, no folder above 7 entries (count every folder you touch yourself, untracked files included).
- Allowed local checks only: `python -I scripts/ci/check_layout.py`, reading, throwaway standard-library `python -I` scripts. NO build, NO test, NO npm, NO tsc, NO vitest.

## Report (at most twelve lines)

Per file: what drifted and the fix (or "matched, read in full"); every new public export and the option name; the tests and what each pins; `check_layout.py` exit code; what you could not verify without the compiler (`ts unit` decides).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
