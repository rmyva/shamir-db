# 182 — PORTABLE-DB-NAMES (task #2054)

Strategy: one rush executor session on branch `portable-db-names`, forked from the green branch `reserved-db-names` (task #2033, head `0337fad8c`). Scope siblings running in parallel in OTHER worktrees: SCRAM-PIN steps 3a and 4a (client tests) and the wire dictionary codec (`shamir-query-types`): do not touch them.

## Goal and why

Task #2033 closed the reserved database names that put a repository inside the system store directory (`users`, `server_meta`, `cache`, `counters`, `audit`, case-insensitive). Its review (round 4) left database names that are fine on one platform and break on another, or collide with each other on disk. A database name becomes a directory name, so a name must never differ from another only by case, never be a Windows device name, and never end in a character Windows silently strips. Fix it at the narrowest layer that owns it: the verifier that owns the reserved names (`crates/engine/shamir-db/src/shamir_db/shamir_db/catalog/reserved_db_names.rs` and its callers); read the branch history (read-only `git log` / `git show`) to see how the reserved-name rule was wired through create, rename, restore and import.

## Acceptance (observed in CI, never run locally)

1. A name is refused with a typed error that names the rule, on EVERY platform (the refusal does not depend on the host OS) when it is: a Windows device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, also with an extension such as `con.txt`); a name ending in a dot or a space; a name equal to an existing name ignoring case. Create, rename, restore and import all go through the one rule.
2. The verifier exception for the spelling `system` that the review noted: establish from the code what the exception is and make it explicit and tested (one named allow-list entry with its reason), not an accident of the check order.
3. Databases already on disk under a name the new rule refuses are NOT broken by this change: opening, listing, dumping and dropping them keeps working (the rule is enforced at creation, rename, restore and import, not at load). Say in the report how you established that.
4. Tests: per rule one positive and one negative case on the REAL entry points (not only on the helper), the existing reserved-name tests stay green, and a test that the case-duplicate refusal also holds across the restore and import routes.

## Out of scope, do NOT touch

The shutdown owner, the wire format, the logical import speed work, specs and guides beyond ONE guide sentence where the user-facing name rules are documented (find it by searching the guide for the reserved names; update only that sentence).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran `scripts/test.sh` in a previous round had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p <crate>` (write) and ONE `cargo clippy -p <crate> --all-targets -j 1 -- -D warnings` for every Rust crate you touched (and for each crate whose call sites you changed), `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (ten lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result.
