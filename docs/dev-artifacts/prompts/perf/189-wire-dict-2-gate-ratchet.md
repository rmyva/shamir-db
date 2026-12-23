# 189 — WIRE-DICT-2.2a GATE-RATCHET (task #2066, step 1 of the package 2 plan)

Strategy: one rush executor session on branch `wire-dict-2-gate`, forked from `wire-dict-2-plan` (which holds package 1 and the plan). Siblings running in parallel in OTHER worktrees: the Rust and TypeScript SCRAM clients, none of them touches `shamir-query-types`. The step after this one (CODEC-CORE, task #2067) adds the wire codec in `wire/codec/`: do not touch that folder except for the source lint below.

## Why this step exists

Package 2 must make every type reachable from the wire roots encodable and decodable in the numeric form (design `docs/dev-artifacts/design/wire-keyword-dictionary.md`, section "Package 2 plan", subsections A to I; read H and I first: they hold the evidence, the corrections and the step list). Eight steps will each convert a set of types. The completeness gate of design 3.3 is what keeps that honest: a check, over the checked-in snapshot and the scanner, that FAILS CLOSED when a wire type is neither converted nor explicitly pending. This step builds the gate and its ratchet BEFORE any type changes, so every later step removes entries from it and the last step leaves none.

## What must be true afterwards (acceptance, observed in CI, never run locally)

1. THE LEDGER. Every type of the snapshot (`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, 238 entries) that is `named`, or is an `indexed` container that transitively holds a `named` type (44 containers, 35 named descendants: section A of the plan), has exactly one status: converted, or pending with the NUMBER of the plan step that converts it (steps 3 to 7 of section H as corrected by section I: read their type lists). Terminals the plan classifies as "stays as it is" (`QueryValue`, `RecordId`, `SecretString`, user record data) are classified, not pending. The ledger starts with everything pending.
2. SHARDED RATCHET. The pending list is split into ONE FILE PER STEP (a small checked-in data file each, owned by that step), so two steps that run in parallel touch different files; the checker reads all shards. A type listed in two shards, in no shard and not converted, or listed pending although the scanner can already prove it converted, FAILS the check with a message naming the type and the shard. A shard that becomes empty is deleted by its step; the final step leaves none.
3. THE SOURCE LINT (design correction I.1b). The check fails when `IndexedKeys(` or `StrictIds::new(` or `StrictIds(` appears in non-test source outside `wire/codec/` (the wire codec folder is the only place the adapters may be applied; today there is no such use, so the allowed list starts empty). It is a ratchet entry with no allowed pending items.
4. EFFECTIVE IDS. For every converted-or-pending type the check records or verifies the numeric identifiers the wire form will use: the declaration index of each field (skipped fields keep their index) and each variant, taken from the scanner's existing declaration-order data; it reports a type whose effective shape cannot be derived (a manual `Serialize`/`Deserialize`, `with`, `flatten`, `from`/`into`/`try_from`/`remote` attributes) as a `hook` entry that the type's step must resolve, and fails closed on an unknown hook. What the scanner ALREADY pins (`deny_unknown_fields`, `from`/`try_from`/`into`, the `BatchOp` table) is not rebuilt; say in the report which of the three new checks reuse it.
5. SCANNER ROBUST TO MOVES BY CONSTRUCTION OF THE PINS, NOT BY SEARCH (design correction I.6). A moved file (the folder limit forces moves) must fail with an error that names the pin to update, never with an unrelated panic; and the registry of pinned paths gets one mechanical place to edit. Evidence from the spike: moving four files broke five scanner tests and the rust-guard `modules` gate (`UNACCOUNTED_FILE`) with unrelated messages.
6. NO TYPE OF THE CRATE CHANGES. No production source file other than the lint's own helper is edited; no DTO, no serde attribute, no codec. The existing tests of the crate stay green.

## Hard constraints

- `wire_dictionary_scan_source.rs` and `wire_dictionary_scan_tests.rs` are at 993 of the 1000 allowed lines: new logic goes into NEW files, one primary item per file; the folder `wire/tests/wire_dictionary/scan/` has to stay at 7 entries or fewer (create a topical subfolder for the ledger and shards if needed; the fixtures folder already exists).
- At most 7 entries per folder, at most 1000 lines per file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening.
- Tests are named by what they pin; each new check has a NEGATIVE control (a fixture that must fail: an unlisted type, a double-listed type, a stale pending entry, an adapter use outside the codec folder, an unknown hook), in the same style as the existing scanner fixtures.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo).

The cargo FIFO is shared by all parallel sessions of the orchestrator: a command can wait 20 to 40 minutes for its turn. A wait without output is the queue, not a hang. Run each gate ONCE after your last edit and wait for its real exit code (`echo "rc=$?"` in the SAME call, nothing piped).

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-query-types` (write) and ONE `cargo clippy -p shamir-query-types --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py` (it reads only Git-listed files: the orchestrator stages everything before its own run; say in the report which new files it could not see), `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

Per acceptance item: what changed (file and line), which existing scanner facts it reuses, the real gate outputs, the ledger counts (pending per step, classified terminals, hooks), what is NOT done and why. A claim you did not observe is not a result. Compose the final reply yourself after any sub-agents have finished.
