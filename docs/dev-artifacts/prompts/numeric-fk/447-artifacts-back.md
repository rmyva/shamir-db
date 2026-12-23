# Brief: ARTIFACTS-BACK (task #2447) - functions and validators can be created over the network again

PR 714 (numeric wire) refuses, on the network, every CREATE or CHECK of a function or validator that carries source or a compiled module, and probably every EXPORT of one (`serialize_artifact_refusal` / `deserialize_artifact_refusal` in `crates/query/shamir-query-types/src/admin/types/ddl/{function_ops,validator_ops}.rs`, with `is_network_admission`; the same rule in the schema-migration DTOs). The design called this temporary, "until artifact policy is settled" (`docs/dev-artifacts/design/field-id-wire.md`, item 13 and the recommendations); the owner's record says that WASM contracts are not part of that program and stay unchanged (`2026-12-15-owner-decisions.md`, Q7). There is no other way to load a function, so stored functions, procedures and validators, a core feature of the product, cannot be used at all, while the guide (`docs/guide-docs/guide/05-functions.md`) describes them.

DECISION: restore what worked before PR 714, with exactly the permission checks that existed then. The body of an artifact (Rust or `shamir` source, WASM bytes, text checksums) is opaque data on the numeric wire: a text or binary value, not a carrier of field names that the protocol interprets. Nothing else about the numeric wire is relaxed.

## Goal

1. Create, replace, check and export of functions and validators work over the network, for WASM and for `lang = "shamir"` and Rust source, alone, in a batch and inside an application schema migration. Go through every place that the refusal reached: DTOs, migration DTOs, engine, server, SDK builders of Rust and TypeScript, vectors with their negative rows, the removal register (rows `ddl-*-function-*`, `ddl-*-validator-*`: retire them by the register's rules with the reason), `is_network_admission` and its thread-local (remove them if nothing else needs them).
2. Security review of your own change: who may create, replace, check, export and compile, with which HMAC, before PR 714 and after your change; the size limits of the frame, of the module and of the source; admission of the module; the compiler resource `compiler://`. It must not be weaker anywhere than before PR 714; name anything that was already weak then, without changing it.
3. If the wire form of the module is base64 text in the numeric form, consider raw binary: smaller and faster, and nothing is released. Change it only if it stays small and all clients and vectors follow; otherwise leave it and say so.

Tests: unit and vector tests; end-to-end tests in Rust over the network: create, call, replace, rename, export, drop a WASM function; a `shamir` function; a validator that refuses a write; the refusals (no permission, wrong HMAC, module over the limit, module that fails admission). The live TypeScript tests `src/__tests__/ddl/e2e-function-wasm.test.ts`, `e2e-ddl.test.ts` and `src/__tests__/engine/e2e-call.test.ts` must pass unchanged. Tests that pinned the refusal are replaced by tests of the restored behaviour. Documentation: the design notes, `KNOWN_LIMITATIONS.md` and the protocol pages say what is true now.

## Not yours

The lowering and dictionary code of the TypeScript client (another lane changed it in the worktree `ts-live-fix-2434`, commit `3f0a73d2c`; read it if you need it), `wire_faults.rs` (task #2438), the derive and codec beyond `is_network_admission` (task #2280), the `shamir` compiler (task #2383), `.github/**`, `scripts/ci/**`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what was restored (file and line), the table of permissions before PR 714, on master, and now, the tests and why they fail without the change, wire changes, the gates you ran, what is open.
