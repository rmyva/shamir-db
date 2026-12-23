Lane SCAN (READ-ONLY, no file edits at all): find stale named-wire TEST fixtures in crates NOT owned by any running migration lane, on this worktree (base numeric-cutover-int-2210).

Context: the flag day removed the named wire; tests that build named requests or decode named replies now fail. Lanes already own: shamir-server lib tests (R2), shamir-client / shamir-query-builder / shamir-server-security / shamir-sync / shamir-wasm-host lib tests (R3), shamir-db and shamir-server integration (R4), shamir-e2e (R5, A5), TypeScript client (B2). Do NOT report anything inside those.

Scope to scan: every other crate and folder with tests: crates/net/** (transport-tcp/http/ws/ipc, shamir-connect), crates/engine/**, crates/query/**, crates/wasm/**, crates/foundation/**, crates/storage/**, crates/index/**, crates/devtools/shamir-bench-utils, benches/, examples/, scripts/, tools/, docs code samples, and TypeScript or JS outside shamir-client-ts (admin UI, napi package tests, tools).

Method: ripgrep for the named-wire producers and consumers the cutover removed or made strict: with_body_codec, BodyCodec, WireChallenge (removed), named-envelope field literals sent as bodies, selector headers, named pong, `bodyCodec`, old bincode file fixtures (bincode files are now rejected), `validate_ping_payload`. Cross-check each hit against the current production API (does the symbol still exist, is the behaviour strict now) so you report only hits that will FAIL to compile or FAIL at run time.

Output (max 50 lines): per crate/folder: file path, symbol, why it fails now (compile error or behaviour), and a suggested owner lane. End with "safe: no hits in <list>" for scanned folders without problems. Never run cargo or tests; read code only.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
