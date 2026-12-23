# 181 — SCRAM-PIN step 4a: TypeScript fixtures behind the two-version server (task #2051)

Strategy: one rush executor session on branch `scram-pin-4a` (forked from `scram-pin-2`). Scope siblings running in parallel in OTHER worktrees: task #2050 (Rust fixtures, branch `scram-pin-3a`): do not touch any `.rs` file; task #2060 edits `shamir-query-types` only; task #2054 edits `shamir-db` catalog code only.

## Goal and why

Same goal as the Rust step 3a, for the TypeScript client tests: before the production TS client flips to v2 (step 4b, a later task), every TS test fixture that plays a server peer by hand must carry an EXPLICIT version and, for v2, the 9-element challenge, so that the flip changes only production. Design `docs/dev-artifacts/design/scram-pin-order.md` section 7, row "4a", and section 5 (the TS rows); read section 4.1 for the exact 9-element layout and 4.5 for the version in the transcript. **No production TypeScript change**; the default hello version stays 1.

## Acceptance (observed in CI: the `ts unit (shamir-client-ts)` job; nothing can be run locally)

1. The fixtures of `crates/client/shamir-client-ts` named by the design (`core/protocol/__tests__/protocol.test.ts`, `core/protocol/session/__tests__/binding.test.ts`, `tls-binding.test.ts`, `identity.test.ts` about lines 208-233, `connect-local.test.ts` about lines 151-153) and every other fixture you find by searching for the challenge array literals and the handshake version constants state the version explicitly; the v2 fixtures carry a well-formed 9-element challenge built from ONE helper, not from copied literals.
2. The previous suite stays green with the v1 meaning unchanged.
3. A few NEW v2 fixtures (not one per file) that a v2-capable runner will need: the 9-element challenge helper and one transcript vector shared with Rust if the design's section 4.1 vectors exist in the repository (reuse them; do not re-derive bytes by hand).
4. Because nothing runs locally, read every changed file twice for the class of error CI would reveal one at a time: imports, types (u64 as `bigint`, `Uint8Array` against `Buffer`), and the test runner's module paths.

## Out of scope, do NOT touch

Any production TypeScript file, any Rust file, specs and guides.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A TypeScript change has NO local check at all (CI runs it). Allowed locally: `python -I scripts/ci/check_layout.py` and read-only inspection. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory. At most 1000 lines per file and at most 7 entries per folder (`.ts` files included; split a fixture file along its seams instead of growing it past the limit; the folder `__tests__` entries count).

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` and `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (ten lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result.
