# 447 - Rust client: opt-in numeric codec on the host/IPC, browser and resumed connections, with byte-capture oracles (tasks #2029 #2028)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fx-l-ipcresume-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch) merged with the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-wire-close.md` (in your worktree): the path key at the top of section 1 explains the abbreviations `Q`, `W`, `WD`, `L`, `K`, `V`, `C`, `P`, `D`, `R`, `N`, `T`, `TW`, `DB`, `E`, `B`, `S`, `H`, `F`, `REST`, `SDK`; then section 3 row 2a ("Rust network paths and matching-codec replies") and section 4 rank 4. Also read the earlier plan `docs/dev-artifacts/reports/2026-12-10-wire-next.md` section 4 (decisions that bind you: numeric stays opt-in, named stays the default, readers first). The native TLS client and the token WS client already accept an explicit numeric codec; the host/DNS, IPC, browser and RESUMED connection constructors still assemble the default Named. Your lane, from the report:

> **Rust live IPC/resume coverage** - `R/client/session/{entry.rs,entry_ws.rs,options.rs}`, `E/{common.rs,session/mod.rs,session/numeric_resume.rs}` (new test file; add isolated IPC listener to the existing fixture). Opt-in/byte capture can start now with existing Ping/typed read; reuse working TCP/WS controls (`E/numeric/native.rs:219-313`); do not touch `R/client/api/request.rs` or token files. Full strict/mismatch and status assertions wait for readers.

Deliver: (1) an additive opt-in (an option on the existing connect options, never a changed default or a changed signature of an existing function) that carries the explicit numeric choice through the host/DNS, IPC, browser and plain/WS-resume constructors, exactly as the TLS and token WS paths already do; the handshake and its transcript do not change. (2) End-to-end oracles in the new test file on the real fixture server: each newly opted-in path (IPC including an isolated IPC listener added to the fixture, browser WS where the fixture allows, and a RESUMED connection) sends its first post-auth/resume request as numeric bytes and gets a numeric reply (assert the actual request and reply bytes through the same capture technique the TCP and WS controls use), a typed read returns the same value as the named run, the default stays named bytes, a named client is still served on the same server, and no request is retried or duplicated on a decode failure. Exclusive write set: exactly the files named above (new files in the same folders when a file would pass 1000 lines or a folder 7 entries).

## Hard constraints

- Named stays the default everywhere; no handshake, protocol-version, token or server change; no edit of `R/client/api/request.rs` or of any token file (another lane owns the token HTTP files); no TypeScript.
- No dependency or version change, no tag or release, no manifest edit. If the work seems to need one, say so in the report and stop that part.
- Queries are built with the query builder, except the byte/serde oracles.
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself, untracked included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item (new items may be `pub` only where the neighbours are).

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run. Re-read every changed file for imports, privacy, unused items, module paths, `cfg(test)` gating.

## Report (at most fifteen lines)

What changed (files, line counts); the new option and every constructor it reaches; each oracle and what breaks it; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why (for example paths the fixture cannot exercise).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
