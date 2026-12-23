# 341 - IDMSGPACK-SERVER-LITERALS (task #2128): the server refuses reserved marker keys in pre-encoded INSERT records

Strategy: one rush executor, own worktree and branch `fix-idmsgpack-2128`, based on `master`. The orchestrator gates, commits, pushes to the fork and reads CI.

Owner decision 2026-12-08: add the server-side check (option (a) of the task).

Facts to verify: `crates/engine/shamir-engine-table/src/write/insert.rs` (about lines 350-434): the id-keyed INSERT path (`op.records_idmsgpack`) checks the structure (`RecordView`) and that every key id resolves, then stores the bytes as they are. Task #2081 fixed only the classification in the Rust and TypeScript SDKs, so a non-standard client can store a record whose key is a reserved query marker (`$query`, `$param`, `$cond`, `$expr`, and any other marker the named path recognises: find the authoritative list in `shamir-query-types` / the record classification code) as plain data.

Build:
1. On that path, refuse a record in which ANY map key (top level and nested maps, arrays of maps included) resolves to a reserved marker name, with a typed validation error naming the marker and the record index. Do it by comparing resolved key ids against the set of marker ids taken from the interner once per op (no full decode into `QueryValue`); a marker name that is not interned cannot occur in the bytes, so a missing id means "no marker possible".
2. Tests (in `tests/` folders): one per marker at top level, one nested two levels deep, one inside an array of maps, one ordinary record with a key that merely CONTAINS a `$` later in the name (accepted, if the named path accepts it), and the existing valid id-keyed inserts still pass.
3. Document the rule in `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md` (one short paragraph where `records_idmsgpack` is described).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
