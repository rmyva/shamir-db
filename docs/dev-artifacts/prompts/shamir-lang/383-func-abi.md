# Brief: SHL-FUNC-ABI (task #2383) - qualified funclib calls through one checked import

The first of the remaining steps of the `shamir` language v2. Read first and completely: `docs/dev-artifacts/reports/2026-12-21-decisions-shamir-lang-v2.md` (sections 4 and 5 are BINDING, with the implementation handoff), the L-A section of `2026-12-21-plan-shamir-lang-v2.md` (file map only), `docs/dev-artifacts/design/shamir-lang-v2-expressiveness.md`, and the import-budget rules in `shamir-lang-design.md` and `shamir-lang-call-refs-addendum.md`. The branch is based on the numeric-guest cutover (L-W), which is not in `master` yet.

## Goal: the ABI and its guards, not the coverage

1. Syntax: a qualified call `folder::name(args)`: the `::` token, parser, AST, name resolution, stable diagnostics for an unknown folder, an unknown name, a name that is not enabled, a wrong number of arguments and a wrong argument type. No bare alias for any funclib function; `len` and the other language primitives stay as they are.
2. One checked-in compiler signature table (qualified name, argument types, result type, arity) with a stable identity as section 4 of the decisions prescribes.
3. ONE new pure-compute import, called only when a module uses a qualified builtin. Admission allowlist, exact import signature, linker registration, the paired-list tests and the compiler's import budget change together in this step.
4. The host dispatches only through an explicit allowlist over `static_builtin()`, and checks allowlist, arity, argument representation, argument types and result representation itself, independently of the compiler. It charges fuel or bounds the work as section 4 prescribes. A hostile module that calls the import directly with bad pointers, lengths, ids, types or oversized values gets a clean refusal, never a panic or an out-of-bounds access.
5. An exhaustive ledger: every name of `static_builtin().names()` is classified as enabled, staged or excluded with a reason; an unclassified new name fails the test. The ledger test also verifies arity and purity/determinism flags.
6. Enabled now: only a small set that proves the ABI for each argument and result kind of the table (strings, integers, booleans, null handling); everything else is staged for SHL-FUNC-STR and SHL-FUNC-MATH, or excluded as section 5 says.

Tests: compile-and-diagnostic tests in `shamir-lang`; host tests in `shamir-wasm-host` that run a compiled module and compare its result byte for byte with `ScalarRegistry::call` over fixed vectors and a seeded random set; hostile-module tests written with `wat` as the existing ones are; budget tests at the limit and one above. `shamir-lang` gets no new dependency (a source-scan test pins this). The emitted WASM must balance the operand stack on every branch: check each emitted sequence by hand, instruction by instruction, because the last defect of this code generator was a missing add before a branch.

Update the language guide and the design documents for what now exists; do not describe staged functions as available.

## Not yours

String concatenation, code-point `len` and indexing (L-A proper), lists, lambdas, recursion defaults, the numeric wire representation, `crates/query/**`, `crates/engine/shamir-engine/**`, `crates/server/**`.

## Compile / build / test policy - MANDATORY, highest priority
Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

## Gates after your last edit

`cargo fmt`, then clippy one crate per invocation for `shamir-wasm-admission`, `shamir-lang`, `shamir-wasm-host`, then `cargo clippy -p shamir-db --all-targets -- -D warnings`, then the layout gate (new untracked files are not seen by it: count them by hand).

## Report

One standalone message in English: per goal item what exists (file and line); the wire format of the import (arguments, result, errors, fuel); the signature table and the ledger counts; the hostile cases covered; every gate with its exit code and whether it ran after the last edit; what cannot be proved by reading and must be watched in CI; what is open. Never write "done" while an item is open.
