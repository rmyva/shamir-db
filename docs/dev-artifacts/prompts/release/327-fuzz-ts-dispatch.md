# 327 - FUZZ-TS-DISPATCH (task #2190, lane 4 of the #2186 reconcile report, follow-up of #2132 / #2143): hostile-input tests for the dispatch of peer frames in the TypeScript client

Strategy: one rush executor, own worktree and branch `fuzz-tsdispatch-2190`, based on `master`. Scope (only these paths): `crates/client/shamir-client-ts/src/core/client/`, `crates/client/shamir-client-ts/src/core/protocol/` (the dispatch side: `protocol.ts`, `scram.ts`, `session/`, `token/`; the byte codec `framing.ts` is the seed producer here, its own decoder tests belong to lane `fuzz-tsproto-2148`), `crates/client/shamir-client-ts/src/platform/session/tls-frame-socket.ts`, `crates/client/shamir-client-ts/src/platform/plain/plain-frame-socket.ts` and `crates/client/shamir-client-ts/src/login/`. New test files only, in NEW folders `__tests__/dispatch/` next to the code under test (count the direct entries of every folder first; the limit is 7). Do NOT touch: `core/support/wire-dict` (the dictionary stack is not on `master`; lanes `fuzz-ts-2132` and the `wire-dict-4-*` rounds own it, so the report's "wire-dict root" cases are out of this lane and must be named as a gap in your report), `core/support/interner-ops.ts` and the Node IPC reader (lane `fuzz-tsproto-2148`), and every Rust crate.

## Why

The reconcile report (`git show research-fuzz-coverage-2186:docs/dev-artifacts/reports/2026-12-08-fuzz-coverage-reconcile.md`, read the row "4. TS protocol dispatch" and the ledger rows 155-158, 162-163, 166-172, 175-176; the inventory is `git show research-untrusted-inventory-2143:docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`) says the places where the TypeScript client TAKES peer frames and acts on them (client dispatch, session establishment, the login exchange, the two frame sockets) have no hostile-input coverage: the framing codec has its own tests, but nothing proves what the client does with a refused or damaged peer frame at the dispatch point. Read both texts first and verify their citations in the code.

## What to build (test code only, deterministic, no new package)

1. A test-only xorshift PRNG with fixed seeds, in the new test folder (copy the small helper of lane `fuzz-tsproto-2148`'s idea; do not import across lanes).
2. Seeds only from the module's own producers: `core/protocol/framing.ts` `encode` (near line 173) and `WsFramer.send` (near line 288), the login request encoder at `login/protocol.ts` (near line 338); login ids are encoded from local id bytes exactly as the existing test `src/__tests__/connection/token/e2e-login.test.ts` does (near line 172). NEVER hand-typed hex. Read the existing tests in the scope folders first and reuse their fake-peer and fake-socket helpers by writing your own copies in your new folder.
3. Entry point: the dispatch point the client really uses to take a peer frame (the response handling of `core/client`, the session-establishment path of `core/protocol`, the login response handling, the receive path of the two frame sockets), never a generic decode function.
4. Mutations: the empty prefix and every proper prefix; a single-byte replacement by 0x00, 0xff, 0x7f, 0x80 at every offset (stride above 512 for large seeds); inflated declared lengths and counts rewritten by parsing the real header (the maximum, one above what the buffer holds, 0xffffffff); chunking: every split point of every seed delivered as separate arrivals must give the same typed outcome as one arrival; N pseudo-random byte strings (about 5 seconds in total).
5. Properties: a refused or damaged peer frame ends in the module's typed outcome (never `RangeError`, never another `Error` class, never a hang, never an unhandled rejection); no session identity is installed and no partial message is delivered to the caller on failure; a valid control frame on a FRESH connection of the same fake peer gives the success, so a refusal is not a broken harness; the same typed outcome across all split points; an accepted mutation decodes to a value that differs from the seed and is stable under re-encode and decode; a per-case 2-second check naming the case; a failing case prints its name, offset, byte and the input as hex (at most 128 bytes).
6. Suspected defects are findings: keep the test as the oracle in its own function whose name starts with `red_` and whose doc comment starts with `RED ORACLE (suspected production defect, kept red on purpose)`; do NOT weaken it, do NOT change production code; list each with file and line.

## Rules

`npm`, `tsc` and `vitest` are NOT run locally (CI runs `ts unit`). Layout: at most 7 entries per folder, at most 1000 lines per file; count the entries of every folder you add a file to first. No machine path in any file. Imports at the top. Comments as short as possible. The typical mistakes of the earlier TypeScript lanes were: a missing import (tsc), an inverted accepted/refused check, wrong hand-typed bytes, checking a property on the wrong value shape (an array instead of the map inside it), an unawaited promise, a fake timer that is never advanced: re-read every file for these before you finish.

## Acceptance (observed in CI, never run locally)

`ts unit` passes in CI except cases deliberately kept red as oracles for suspected production defects (listed with file and line). The report lists the number of cases per property, the gap named above (wire-dict root cases), and every path you can see that would throw an untyped error, hang, install an identity or deliver a partial message on a refused frame.

## Out of scope, do NOT touch

Production code, `package.json`, lockfiles, dependencies, vitest config, workflows, documents, Rust code, `CHANGELOG.md`, versions, `core/support/wire-dict`, `core/support/interner-ops.ts`.

## Time bound

One run.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. This lane touches no Rust crate, so no cargo command is needed at all. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree (an earlier round a delegated worker ran `rm -rf` on a directory OUTSIDE the worktree; that must never happen again). If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory. At most 1000 lines per source file, at most 7 entries per folder. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
