# 471 - Repair the 61 TypeScript typecheck errors of the third wire batch (task #2272, under #2030)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `bn-ts-fix-2210`, based on `batch-n-2210` (head `c6d87554a`: the third wire batch merged on top of the landed second batch). The orchestrator commits, pushes and runs CI. Nothing may be built or tested (no npm, tsc, vitest, node test run): the CI `tsc` of the fork run is the only compiler, and it just reported the errors listed at the END of this brief (the same set in three jobs: `ts unit`, `node binding`, `typescript client tarball`). Because the TypeScript of several lanes was never compiled, expect that fixing these may uncover a SECOND wave of errors after the first pass: read every changed file again for the whole class of error.

## What and why

The TypeScript lanes of this batch (SW3 subscription demux and readers, wn9/wn10 typed-reply readers and the extracted `typed-reply-shared.ts`, the sw3-fix, ts-reconcile and ts-tables-once lanes) were written by executors that cannot run the compiler. Root causes, from the orchestrator's reading (verify each before editing, the line numbers are the CI's):

1. **`SubId` (about 25 errors).** `core/builders/write/batch.ts:32` imports `SubId` from `core/stream/subscribe.ts`, which declares it locally but does not export it. Elsewhere (`entry/ws/token-lifecycle.ts` lines 94-115, `core/client/__tests__/subscription-handle.test.ts:76`) a `SubId` value is passed where a plain `number` is required, and tests build `{ kind: 'event', sub: number, ... }` where the type `SubscriptionPush` (and `TokenPush`, `TokenWsRequest`) now says otherwise. Decide ONE consistent definition of `SubId` (find where the type was introduced and what the exact-u64 normalization of `adapters/impl/c4k/subscription/ids.ts` returns), export it once, and make every consumer and every test agree with it. Do not widen types with `any`; do not change wire behavior.
2. **`core/client/__tests__/subscription-router.test.ts`** uses names it never defines or imports (`SubId`, `pushFromLiteral`, `EVENT_HEX`, `ROUTING_WIDTH_HEX`, `GAP_HEX`, `CLOSED_SAME_SEQ_HEX`, `SubscriptionHandle`), has `await` outside an async function and an implicit `any` parameter: a rewrite or merge of this file lost its header/helpers. Look at `git log -p` of the file and at the sibling tests to restore the missing definitions from the committed source, never from memory; fixture bytes come from the shared vectors by name or from the sibling files' constants.
3. **`adapters/impl/c4k/typed-reply-shared.ts`** (new in this batch, extracted from `query-record.ts`): `readFieldMap` is used but neither defined nor exported (also imported by `changes-since-reply.ts`, `export-receipt-reply.ts`, `query-record.ts`, `seed-status-reply.ts`); the `ReplyKind` union lacks `'optChecksum16'` (used at lines 307 and 400 and by `seed-status-reply.ts:75`); `StrictReader.readU8/readU16/readU32` are `private` (lines 207-227): use only the PUBLIC reader API, do not widen `primitives/reader.ts`. Find the lane history of `readFieldMap` (`git log -S readFieldMap`) and the pre-extraction version in `query-record.ts` of the base commit `a358ab519`.
4. **`adapters/impl/c4k/subscription/`**: `grant.ts` uses `normalizeU64` without importing it (lines 148, 166); `grant-slot.ts:21` imports `../c4j/query-value.js` (wrong folder depth: compute it); `data.ts:168` uses `StrictReader` as a value but imports it with `import type`; `__tests__/grant-slot.test.ts` imports `../../c4l/batch-response.js`, `../../../../primitives/reader.js` and `../../../../primitives/writer.js` with the wrong number of `../` (compute them from the folder depth: this test lives 5 folders below `wire-dict/`) and reads `.sub` from `CheckedGrant` (line 176), which has no such property: use the actual public accessor of the type.
5. Two stragglers: `adapters/__tests__/c4l/schema-migration-replies.test.ts:139` (`object` is not `WireValue`) and `entry/__tests__/token-ws-client.test.ts:233` (`{ op: 'execute' }` is not a `TokenWsRequest`).

## How to work

- Group by root cause, fix at the narrowest owner, re-read every touched file and every file that imports a symbol you change (grep ALL importers including tests; ESM `.js` suffixes; `import type` vs value import; `noUncheckedIndexedAccess`; exhaustive switches; no `any`, no `@ts-ignore`, no `as unknown as` to silence an error).
- Count `../` for any relative path with a bounded script over ABSOLUTE paths (`timeout 20 python -I ...`; a previous executor wrote an unbounded loop that hung its session for an hour: no `while` loop without a guaranteed exit, no relative-path walking).
- Never change behavior, error classes or the shared vectors, the Rust code, the generated tables, manifests or dependencies. Keep the layout limits (files under 1000 lines, at most 7 entries per folder).
- Allowed local checks: `python -I scripts/ci/check_layout.py`, reading, bounded stdlib scripts. NO build, NO test.

## Report (at most fifteen lines)

Per root cause: the decision taken (for `SubId`: the final definition and the exported name), files changed, how many of the 61 errors it removes; anything you could not resolve or that needs a Rust/owner decision; any error class you suspect will appear in the next wave (tests that run only after typecheck passes); `check_layout.py` exit code.

## The CI errors (verbatim, 61)

```
src/core/builders/write/batch.ts(32,47): error TS2459: Module '"../stream/subscribe.js"' declares 'SubId' locally, but it is not exported.
src/core/client/__tests__/client.test.ts(557,33): error TS2345: Argument of type '{ kind: "event"; sub: number; seq: number; data: Uint8Array<ArrayBufferLike>; }' is not assignable to parameter of type 'SubscriptionPush'.
src/core/client/__tests__/subscription-handle.test.ts(76,35): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/core/client/__tests__/subscription-router.test.ts(127,19): error TS2304: Cannot find name 'SubId'.
src/core/client/__tests__/subscription-router.test.ts(132,18): error TS2304: Cannot find name 'pushFromLiteral'.
src/core/client/__tests__/subscription-router.test.ts(132,34): error TS2304: Cannot find name 'EVENT_HEX'.
src/core/client/__tests__/subscription-router.test.ts(133,18): error TS2304: Cannot find name 'pushFromLiteral'.
src/core/client/__tests__/subscription-router.test.ts(133,34): error TS2304: Cannot find name 'ROUTING_WIDTH_HEX'.
src/core/client/__tests__/subscription-router.test.ts(145,27): error TS2304: Cannot find name 'SubId'.
src/core/client/__tests__/subscription-router.test.ts(172,18): error TS2304: Cannot find name 'pushFromLiteral'.
src/core/client/__tests__/subscription-router.test.ts(172,34): error TS2304: Cannot find name 'GAP_HEX'.
src/core/client/__tests__/subscription-router.test.ts(173,18): error TS2304: Cannot find name 'pushFromLiteral'.
src/core/client/__tests__/subscription-router.test.ts(173,34): error TS2304: Cannot find name 'CLOSED_SAME_SEQ_HEX'.
src/core/client/__tests__/subscription-router.test.ts(175,24): error TS2304: Cannot find name 'SubscriptionHandle'.
src/core/client/__tests__/subscription-router.test.ts(182,5): error TS1308: 'await' expressions are only allowed within async functions and at the top levels of modules.
src/core/client/__tests__/subscription-router.test.ts(186,12): error TS1308: 'await' expressions are only allowed within async functions and at the top levels of modules.
src/core/client/__tests__/subscription-router.test.ts(186,38): error TS7006: Parameter 'r' implicitly has an 'any' type.
src/core/protocol/token/__tests__/dispatch/token-ws-dispatch.test.ts(521,15): error TS2322: Type 'TokenPush | undefined' is not assignable to type '{ push: string; sub: number; seq: number; } | undefined'.
src/core/support/wire-dict/adapters/__tests__/c4l/schema-migration-replies.test.ts(139,21): error TS2345: Argument of type 'object' is not assignable to parameter of type 'WireValue'.
src/core/support/wire-dict/adapters/impl/c4k/changes-since-reply.ts(30,18): error TS2305: Module '"./typed-reply-shared.js"' has no exported member 'readFieldMap'.
src/core/support/wire-dict/adapters/impl/c4k/export-receipt-reply.ts(23,18): error TS2305: Module '"./typed-reply-shared.js"' has no exported member 'readFieldMap'.
src/core/support/wire-dict/adapters/impl/c4k/query-record.ts(58,35): error TS2305: Module '"./typed-reply-shared.js"' has no exported member 'readFieldMap'.
src/core/support/wire-dict/adapters/impl/c4k/seed-status-reply.ts(42,35): error TS2305: Module '"./typed-reply-shared.js"' has no exported member 'readFieldMap'.
src/core/support/wire-dict/adapters/impl/c4k/seed-status-reply.ts(75,43): error TS2820: Type '"optChecksum16"' is not assignable to type 'ReplyKind'. Did you mean '"checksum16"'?
src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/data.test.ts(45,28): error TS2345: Argument of type '{ kind: "event"; sub: number; seq: number; data: Uint8Array<ArrayBufferLike>; }' is not assignable to parameter of type 'SubscriptionPush'.
src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/data.test.ts(147,18): error TS2345: Argument of type '{ kind: "event"; sub: number; seq: number; data: Uint8Array<ArrayBufferLike>; }' is not assignable to parameter of type 'SubscriptionPush'.
src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/grant-slot.test.ts(16,81): error TS2307: Cannot find module '../../c4l/batch-response.js' or its corresponding type declarations.
src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/grant-slot.test.ts(17,40): error TS2307: Cannot find module '../../c4l/batch-response.js' or its corresponding type declarations.
src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/grant-slot.test.ts(18,46): error TS2307: Cannot find module '../../../../primitives/reader.js' or its corresponding type declarations.
src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/grant-slot.test.ts(19,28): error TS2307: Cannot find module '../../../../primitives/writer.js' or its corresponding type declarations.
src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/grant-slot.test.ts(176,32): error TS2339: Property 'sub' does not exist on type 'CheckedGrant'.
src/core/support/wire-dict/adapters/impl/c4k/subscription/data.ts(168,22): error TS1361: 'StrictReader' cannot be used as a value because it was imported using 'import type'.
src/core/support/wire-dict/adapters/impl/c4k/subscription/grant-slot.ts(21,37): error TS2307: Cannot find module '../c4j/query-value.js' or its corresponding type declarations.
src/core/support/wire-dict/adapters/impl/c4k/subscription/grant.ts(148,40): error TS2304: Cannot find name 'normalizeU64'.
src/core/support/wire-dict/adapters/impl/c4k/subscription/grant.ts(166,17): error TS2304: Cannot find name 'normalizeU64'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(207,25): error TS2341: Property 'readU8' is private and only accessible within class 'StrictReader'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(213,27): error TS2341: Property 'readU8' is private and only accessible within class 'StrictReader'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(217,27): error TS2341: Property 'readU16' is private and only accessible within class 'StrictReader'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(221,27): error TS2341: Property 'readU32' is private and only accessible within class 'StrictReader'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(227,47): error TS2341: Property 'readU8' is private and only accessible within class 'StrictReader'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(307,10): error TS2678: Type '"optChecksum16"' is not comparable to type 'ReplyKind'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(345,16): error TS2304: Cannot find name 'readFieldMap'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(347,42): error TS2304: Cannot find name 'readFieldMap'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(350,53): error TS2304: Cannot find name 'readFieldMap'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(400,29): error TS2678: Type '"optChecksum16"' is not comparable to type 'ReplyKind'.
src/core/support/wire-dict/adapters/impl/c4k/typed-reply-shared.ts(401,11): error TS2367: This comparison appears to be unintentional because the types '"checksum16"' and '"optChecksum16"' have no overlap.
src/entry/__tests__/token-ws-client.test.ts(206,31): error TS2345: Argument of type '{ kind: "event"; sub: number; seq: number; data: Uint8Array<ArrayBufferLike>; }' is not assignable to parameter of type 'SubscriptionPush'.
src/entry/__tests__/token-ws-client.test.ts(233,39): error TS2345: Argument of type '{ op: "execute"; }' is not assignable to parameter of type 'TokenWsRequest'.
src/entry/ws/token-lifecycle.ts(94,81): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(95,28): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(95,59): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(96,41): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(97,31): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(102,31): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(109,105): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(109,134): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(109,177): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(109,260): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(113,39): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(115,96): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
src/entry/ws/token-lifecycle.ts(115,201): error TS2345: Argument of type 'SubId' is not assignable to parameter of type 'number'.
```

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
