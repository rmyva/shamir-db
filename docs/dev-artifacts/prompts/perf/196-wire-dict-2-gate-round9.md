# 196 — WIRE-DICT-2.2a GATE-RATCHET round 9: conversion must not weaken the order check (task #2066, step 1 of the package 2 plan)

Strategy: the SAME rush executor session `wd2g-1` continues on branch `wire-dict-2-gate` (head `51d588581`, CI-green on `shamir-query-types`). The gate is the test code under `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/` (scanner `scan/`, ledger `ledger/`, the snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`). Siblings in OTHER worktrees, running at the same time, convert real types: they edit ONLY the type's own file, one line of the snapshot, one line of `ledger/shards/step_N.txt` and test files under `wire/codec/tests/derive/converted/`. Do not touch those paths and do not change the format of `hooks.txt`, the shards or the snapshot.

## Why this round exists

A first real conversion (`VisibilityState`, `VisibilityWait`: `#[derive(WireCodec)]` with `#[serde(remote = "Self", ...)]`, CI-green) shows how the gate behaves once a type leaves the plain derive. The independent review of the gate (round 7) listed defects that matter exactly now, because the numbering of a converted type IS the declaration order and the conversion rounds of three steps are starting. Three of them are this round:

1. THE ORDER CHECK TRUSTS THE SNAPSHOT'S `impl` FIELD. The test `snapshot_order_pins_declaration_order_of_every_derived_wire_type` (in `scan/parts/wire_dictionary_scan_snapshot_tests.rs` and its helpers in `scan/parts/`) compares the declaration order of variants and fields in the source with the snapshot only for types whose snapshot entry says `"impl": "derived"`. The `impl` value is read from the snapshot, not derived from the source, so a conversion or a hand-written pair can make a type fall out of the order check without any gate noticing, and a numeric id that follows declaration order is then unprotected.
2. TWENTY-ONE TYPES WITH AN `unreachable_reason` ARE NOT ORDER-CHECKED. Snapshot entries that carry an `unreachable_reason` (they are named wire types that no root reaches today) are skipped by the same check. They get numbers too the day a root reaches them.
3. THE DETECTOR OF CONVERSION. `ledger/wire_dictionary_ledger/core/detector.rs` (`converted_types`, `converted_types_from_source`) decides from source text which types are converted. The review found: a HALF conversion (`remote = "Self"` or a `WireCodec` derive without the other half, or a manual `Serialize` without a manual `Deserialize`) must fail, not count as converted; a type of the same NAME in another file must not make a snapshot type count as converted (the match is by the snapshot's `path`); and conversion is detected only in `src/wire`.

## What must be true afterwards (acceptance, observed in CI, never run locally)

Work the three items in order, each with its failing fixture FIRST (a fixture is a string of Rust source and a snapshot entry in the existing fixture style of `scan/` and `ledger/ledger_fixture_tests.rs`: it must FAIL on the code as it stands and pass after your change; say in the report which fixture failed before).

1. Derive the effective implementation kind of every snapshot type FROM ITS SOURCE (plain `Serialize`/`Deserialize` derive; `WireCodec` derive with `remote = "Self"`; hand-written pair; mixed) instead of reading `impl` from the snapshot; apply the declaration-order comparison to every type whose source is a plain derive or a `WireCodec` derive (a hand-written pair has no declaration order to pin: it keeps its explicit oracle). Fixtures: a plain-derive type and a `WireCodec` type, each with two variants swapped against the snapshot: both fail; a hand-written pair with the snapshot order passes. The snapshot's `impl` field may stay in the file; if the derived kind disagrees with it, report it as a mismatch with both values (the snapshot says `derived`, the source says converted, is expected after a conversion: that case is NOT a mismatch; only plain-derive-versus-hand-written is).
2. Apply the same order check to the types that carry an `unreachable_reason`. Fixtures: an unreachable type with swapped fields fails.
3. Detector: (a) a half conversion fails with a message that names the type and the missing half; (b) the match of a type to its source is by the snapshot's `path` (and name), so an unrelated type of the same name elsewhere changes nothing; fixture for each. Part (c), detection outside `src/wire`, only if it is a one-line change of a path filter; otherwise leave it and name the file in the report.

Existing fixtures and the tests of `hooks.txt` and the shards must keep passing; `ledger/` has 7 entries and `scan/parts/` must not pass 7: put new code in the existing files or a new file in a folder that has room, and say which. At most 1000 lines per file.

## What this round does NOT do

Everything not named above: no change to the codec, the derive, a production type, a snapshot entry, a shard or `hooks.txt`; no change of the visibility of existing items except where a new function needs `pub(in crate::wire::tests::wire_dictionary)` (no wider); the other review items (the helper table keyed by module strings, the adapter lint, the visibility widening) are later rounds.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

The cargo FIFO is shared by all parallel sessions of the orchestrator; a wait without output is the queue, not a hang. Use LOCAL CLIPPY as your type-check loop, as often as you need, ALWAYS from inside your worktree directory: `cargo clippy -p shamir-query-types --all-targets -j 1 -- -D warnings`, each time with its real exit code printed inside the same command (`; echo rc=$?`; a pipe to `tail` hides the code). Local clippy does NOT show code-generation-time errors (a recursion-limit E0275 appears only when the test target is built); CI is the compiler, so read the generated shape of every converted enum for that class of error yourself, and read each new function once for the E0382 and closure class of error. Do NOT start internal workers or sub-agents: round 7 of this very task hung 40 minutes on one. Work the three items strictly one after another and stop at the first one you cannot finish; write the report as soon as the gates are in.

## Gates after your LAST edit, each with its real exit code

`cargo fmt -p shamir-query-types` (check the rc; a file that does not parse is silently skipped), local clippy as above, the vis gate (`python -I <ORCH>/vis_widen_base.py <WORKTREE> HEAD`; `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository). `python -I scripts/ci/check_layout.py` reads only Git-listed files: the orchestrator stages everything before its own run; count the entries of every folder you added a file to yourself (7 at most) and say which new files layout could not see.

## Report (fourteen lines at most)

Per item: done or not, which fixture failed before your change and why, the real gate outputs. List every file you touched and which folders you checked for the 7-entry limit. A claim you did not observe is not a result.
