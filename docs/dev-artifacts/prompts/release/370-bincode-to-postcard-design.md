# 370 - leaving bincode for postcard before 0.1.0: inventory, format versioning and slicing (task #2208, design only)

Strategy: one rush executor, own worktree and branch `bincode-design-2210`, based on `origin/master`. You write ONE design document; no production code, no manifest or lockfile change. The orchestrator reviews, commits and turns your slicing into implementation lanes. Nothing may be built, tested or run.

## Why

`bincode 1.3.3` is declared in 11 crates (`shamir-types`, `shamir-storage`, `shamir-wal`, `shamir-tx`, `shamir-index-core`, `shamir-index`, `shamir-vector`, `shamir-engine`, `shamir-engine-repo`, `shamir-engine-table`, `shamir-engine-validator`). The bincode project stopped for good (RUSTSEC-2025-0141, ignored in `deny.toml` with the note "~30 on-disk-durable call sites ... deliberately deferred"). The owner decided on 2026-12-09: move to `postcard` BEFORE 0.1.0, as its own project with a format version, because after the release the on-disk format becomes a contract.

## What to deliver: `docs/dev-artifacts/design/bincode-to-postcard.md`

1. **Inventory**: every bincode call site (search `bincode::` and every `serialize`/`deserialize`/`Options` use, including tests and benches) with file and line, the type it encodes, and its class: (a) durable on disk (WAL entries, snapshots, vector index snapshots, interner, index metadata, manifests, anything a restart or a backup reads back), (b) durable in transit between processes or peers (replication, seed streams), (c) in-memory or test-only. Say for each durable site where its bytes are framed, checksummed and versioned today.
2. **Encoding differences that matter**: bincode 1 fixed-width integers and lengths versus postcard varints; enum tags; `Option`; serde features that a non-self-describing format refuses (`deserialize_any`, `untagged`, `flatten`, `skip_serializing_if` asymmetry) found at our sites; size limits (bincode `Options::with_limit` versus postcard's slice-based decoding) and the trailing-byte strictness we landed in #2203 (`from_bytes` versus `take_from_bytes`): every durable decode must keep refusing trailing bytes and oversize inputs with typed errors.
3. **Format versioning and old data**: per durable family, how a reader tells the new encoding from the old one (existing version byte, a bumped magic, a manifest field), and the policy for old bincode files: refuse with a typed, actionable error, or read old and write new. Read `docs/` for the compatibility promise of the alpha line and recommend one policy with its cost; the owner decides, so put the decision as an explicit question at the end.
4. **Slicing**: implementation lanes with disjoint write sets (by crate or by family), their order (lower layers first, shared helpers once), the oracle of each (golden bytes per type, round trip, refusal of truncated/trailing/oversize input, the old-format verdict), and which lane removes the `deny.toml` ignore. A shared helper crate is NOT allowed (no new crate); a helper module inside the lowest crate that needs it is fine.
5. **Dependency note**: `postcard` version and features to use (no `std`-off games, `alloc` and `use-std` as needed), checked against `cooldown.toml` (published at least 3 days ago) and the `deny.toml` license allowlist; say the exact version line to add and to which manifests. Do not edit any manifest.

## Rules

At most 1000 lines in the document. No absolute machine paths in the repository.

## Report (at most twelve lines)

Counts per class, the recommended old-data policy and the owner question, the lanes in order with their write sets, the postcard version line, open risks.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
