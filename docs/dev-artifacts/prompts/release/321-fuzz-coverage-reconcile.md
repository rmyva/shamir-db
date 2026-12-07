# 321 - FUZZ-COVERAGE-RECONCILE (task #2186, follow-up of #2143 and #2132): which rows of the untrusted-input inventory are still not covered by a hostile-input lane

Strategy: one read-only research executor (role `research`), own worktree and branch `research-fuzz-coverage-2186`, based on `master`. You change NO code. The only file you create is the report named below.

## Why

The inventory `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md` (read it with `git show research-untrusted-inventory-2143:docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`) marks 137 rows `U` = uncovered by the first ten lanes. Since then about 45 further lane branches were written, all on `fork/fuzz-*` (wave 1: `fuzz-ts-2132`, `fuzz-root-2132`, `fuzz-seed-2132`, `fuzz-conn-2132`, `fuzz-wal-2132`, `fuzz-manifest-2132`, `fuzz-dump-2132`, `fuzz-wasm-2132`, `fuzz-index-2132`, `fuzz-record-2132`; waves 2 and 3: `fuzz-http-2145`, `fuzz-login-2146`, `fuzz-ws-2147`, `fuzz-tsproto-2148`, `fuzz-wasmhost-2150`, `fuzz-syncstamp-2151`, `fuzz-restore-2152`, `fuzz-replreceipt-2153`, `fuzz-vectorload-2154`, `fuzz-secstores-2155`, `fuzz-idxcore-2156`, `fuzz-idxstate-2157`, `fuzz-follower-2158`, `fuzz-seedverify-2160`, `fuzz-clientdec-2161`, `fuzz-wsupgrade-2162`, `fuzz-tokengrammar-2163`, `fuzz-typesid-2164`, `fuzz-funclib-2165`, `fuzz-preflight-2166`, `fuzz-validatordec-2167`, `fuzz-wsorigin-2168`, `fuzz-hostresolve-2172`, `fuzz-proxyresolve-2173`, `fuzz-clientresume-2174`, `fuzz-dertls-2176`, `fuzz-ktav-2177`, `fuzz-shellinput-2178`, `fuzz-backupgate-2179`, `fuzz-pemserver-2180`, `fuzz-pemclient-2181`, `fuzz-tunables-2182`, `fuzz-tlsload-2183`, `fuzz-bootstrapstdin-2184`, `fuzz-ipcendpoint-2185`, `fuzz-idxstate2-2171`, `fuzz-synchandshake-2170`). Nobody has reconciled the two lists. Do it now, so that the next lanes are chosen from facts.

## What to produce (one file: `docs/dev-artifacts/reports/2026-12-08-fuzz-coverage-reconcile.md`)

1. A table with ONE row per inventory row marked `U` (keep the inventory's own row identity: crate, path:line, function): the lane branch or branches that now cover it with the test file and line of the call into the named production consumer, or `none`. Read the test source with `git show fork/<branch>:<path>` (read-only); a lane name is not evidence, a test file that calls the consumer is.
2. A second table: rows where a lane exists but its tests do NOT enter the named consumer (a fixture decoder, a lower layer, a copy of the logic), and rows covered only by a lane whose brief exists but whose tests were not found.
3. The remaining uncovered rows, grouped into at most six further lanes with non-overlapping scopes (crate paths), the seeds to use (encoder output of the same crate, never hand-typed bytes) and the primary oracle. Say which rows you leave out and why (for example parsers that run only inside the guest).
4. State plainly that CI results were not read: coverage here means test source that exists, not tests that pass.

Separate OBSERVED facts (with `file:line` and the branch) from INFERRED ones and from "not checked". A claim you did not read in the code is not a result.

## Out of scope, do NOT touch

Any file other than the report; versions, dependencies, workflows, `CHANGELOG.md`.

## Time bound

One run. Work row by row from the inventory tables; use `git grep` on the lane branches for the production function names.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
