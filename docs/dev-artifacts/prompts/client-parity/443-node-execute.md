# Brief: NODE-EXECUTE (task #2443, step 1) - batches run from the Node package again

`execute(db, batch)` of the Node package `shamir-client` (`crates/client/shamir-client-node`) takes the plain object of a TypeScript `Batch.build()` and must return plain objects with alias-keyed, field-named rows. Since the numeric wire (PR 714) it cannot run at all: the wrapper encodes the named object and the binding accepts only the numeric form. 153 of 187 live tests under `tests/e2e` fail because of it.

DECISION: there is ONE lowering of names to ids, in the TypeScript package. It is exported as `createNumericExecutor`, `encodeReplRequest` and `decodeReplResponse` from `@shamir/client/numeric` (`crates/client/shamir-client-ts/src/numeric.ts`, `src/core/support/dictionary/numeric/`). The Node wrapper uses it. The documented call stays valid. No second lowering, no named decoder in Rust, no bundler.

## Goal

1. The wrapper has one executor per client instance (a reconnected client gets a fresh one) and loads `@shamir/client/numeric` lazily with `await import(...)`. `@shamir/client` is an OPTIONAL peer dependency at the exact current version plus a local development dependency `file:../shamir-client-ts`; `require('shamir-client')`, connecting, `ping`, `createScramUser` and the like work without it, and `execute` without it fails with an error that says what to install. No package version changes.
2. The binding returns a success as `DbResponse::Batch { response }`, so that success and error are both a numeric `DbResponse`, as the executor expects. The error is recognised before any generic decoding and thrown as the package's own `ShamirDbError`.
3. Numbers: integers that fit are `number`, others `bigint`; a `bigint` outside the 64-bit range is refused before anything is sent; binary values survive in both directions.
4. `repl` keeps taking and returning bytes, now numeric; the two helpers are what a caller uses.
5. Unit tests that need no server and would have caught this: a golden request (the documented quick-start batches lowered in JavaScript to committed bytes; a Rust test of the binding decodes the same bytes as `BatchRequest`); golden replies from Rust bytes (rows with ids, projection, grant, fault) replayed by a fake native; a fake native that refuses every map with a non-integer key. The old wrapper test that asserts "the FFI Buffer retains named request fields" goes: it locked the defect in.
6. Live suite: `01` and `16` use the replication helpers; `20` expects 31 fixtures; `22` drops its hand-made named buffer and otherwise keeps its assertions (separate migration codes come from task #2438; list what depends on it). Go through all files of `tests/e2e/tests` in your head against the new behaviour; tests are changed only where they use an API that was removed on purpose.
7. Packaging and CI edges: the clean-consumer checks (`.github/workflows/package-artifacts.yml`, `ci.yml` job `node-binding`) install both tarballs and run one `execute` path without a server as far as possible, and keep one check with only the Node tarball; `scripts/ci/matrix/edges.toml`: a change to the lowering of the TypeScript package selects the Node tests. These are the ONLY CI files you may edit; the branch `live-gate-2434` changes the same files elsewhere, so keep the edits narrow.
8. `node-client.md`, `wrapper.d.ts`, the crate comments: what is true now.

Not yours: the other missing capabilities of the Node package (step 2 of this task), sessions, the lowering itself (if you find a defect in it, fix it there with a unit test and say so).

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci`, `npm run typecheck`, `npm run build` (its output `dist/` is ignored by git) and single vitest files; in `crates/client/shamir-client-node` the JavaScript unit tests that need no native build; all under the CPU cap of the launch message. The live suite runs in CI.

Report: one standalone message in English: per goal item the change (file and line); tests and why they fail without the change; package and lock file changes; the gates you ran; which live tests you expect to pass and which not, with the reason; what is open.
