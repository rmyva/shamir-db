# 363 - merge the landed master into the wire dictionary integration branch (task #2028 groundwork)

Strategy: one rush executor, own worktree and branch `wire-integ-2210`, created from `wire-dict-2-integ` (326 commits ahead of master). The orchestrator has started `git merge --no-commit --no-ff origin/master` in the worktree: the tree holds the merge with CONFLICT MARKERS in seven files (find them with `git status` and by searching for the markers; read-only git is fine). Resolve them by editing the files; the orchestrator completes the merge commit, gates and pushes. Nothing may be built, tested or run.

## Why

The integration branch carries the numeric wire body (dual named/numeric ingress, one decoder per message chosen by classifying the complete inner body once, the reply encoded with the codec of the request). Master has meanwhile landed strict decoding (#2203: peer frames, handshake, resume proof, reopen metadata and persisted index metadata refuse trailing bytes through a depth-free extent scanner; HTTP and token-WS hostile-input hardening; the typed string-`kind` refusal on the named reply arm in the Rust client). Both sets of contracts must hold after the merge; this is a SEMANTIC merge, a clean-looking textual resolution is not evidence.

The seven conflicted files: `crates/client/shamir-client-ts/src/core/support/interner-ops.ts`, `crates/client/shamir-client/src/client/api/request.rs`, `crates/client/shamir-client/src/client/transport/token/status.rs`, `crates/server/shamir-server-security/src/security/perimeter/http_rest/executor.rs`, `.../http_rest/tests/mod.rs`, `crates/server/shamir-server/src/engine/db_handler/handler/core.rs`, `crates/server/shamir-sync/src/sync/connection/token_ws/token_loop.rs`.

## What to deliver

1. Resolve every conflict keeping BOTH intents: master's strictness (trailing-byte refusal, the bounded iterative scanner and its error classes, the typed `kind` refusal, #2149 dispatch hardening, every master test and its assertion) and the integration branch's body-codec routing (classification once, matching bounded preflight and one decoder, reply codec equals request codec, no retry under the other decoder, no fallback resend). Where the two touch the same function, compose them: the classification and preflight of the integration decide WHICH decoder, master's strict decoder rules decide HOW it refuses. Never restore an old master or old integration body that the other side replaced; never weaken or delete a test of either side.
2. `crates/server/shamir-server/src/engine/db_handler/handler/core.rs` is a size-limited file (master leaves it just under 1000 lines): after resolution it must stay at most 1000 lines; if the composed code would exceed it, move code into a sibling file of the same folder (one primary item per file, `mod.rs` re-exports only) instead of dropping anything, and keep every folder at most 7 direct entries (count untracked files).
3. Check, by reading, that every caller of every function whose signature you touched still matches its definition on this tree (a clean merge of the other files is not evidence; search for the call sites), that no conflict marker remains anywhere (scoped searches under `crates/`, not the whole tree), and that no new `#[allow]` or visibility widening was introduced.
4. Report any place where the two contracts genuinely contradict each other (cannot both hold) with file and line, and what you chose; do not silently pick one.

## Acceptance (observable in CI)

The touched crates compile and their lib tests pass on Linux and Windows (`shamir-client`, `shamir-server`, `shamir-server-security`, `shamir-sync`, `shamir-query-types`, the TS unit tests), no master test lost or weakened, layout and rust-guard structure pass.

## Report (at most twelve lines)

Per conflicted file how it was resolved, contradictions found, line counts of changed files and entry counts of touched folders, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
