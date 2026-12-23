# 179 — WIRE-DICT-2, package 1: codec primitives (task #2060)

Strategy: one rush executor session (about 150 minutes including the machine-wide cargo queue), then the orchestrator reviews, gates, commits and dispatches targeted CI. Package 1 of 5 of task #2028; the later packages (#2061 to #2064) depend on it.

## Contract of this package

Build, in PRODUCTION code of `shamir-query-types`, the two primitives of design `docs/dev-artifacts/design/wire-keyword-dictionary.md` (sections 3.2 and 3.3, and the section "Spike round (2026-11-29)" at its end, which is NORMATIVE):

1. **The serializer adapter** (`IndexedKeys`): wraps a serde `Serializer` and writes the field index instead of the field name for structs (`serialize_field` writes the current index, `skip_field` advances the counter without writing, the map length already excludes skipped fields), the variant index instead of the variant name for every `serialize_*_variant` (unit variants as a bare unsigned integer, payload variants as a one-entry map `{index: payload}`), and passes values, dynamic-key maps, sequences and bytes through unchanged.
2. **The strict streaming decoder wrapper** (`StrictIds`): wraps a MessagePack `Deserializer`; `deserialize_identifier` accepts an UNSIGNED integer only (positive fixint, `uint8`, `uint16`, `uint32`, `uint64`); a string, a byte string AND a SIGNED marker (for example `d0 01`, a signed int8 whose value is a valid index) are a typed protocol error; a positional ARRAY where a struct is expected is a typed error, also for the payload of a struct variant (rmp-serde routes it through its tuple path); string VALUES, user data and the alias keys of dynamic maps are untouched. The wrapper must interpose on map and sequence seeds, struct, enum and variant access and the `visit_some` / newtype callbacks, or nested values escape it.
3. **The macro-assisted external form of an internally tagged enum** (design 3.3 / 3.4, spike rulings): a declarative `macro_rules!` that, from ONE declaration, generates the wire-only externally tagged enum (unit variant as a bare unsigned integer, payload variant as `{index: payload}`) with the strict unsigned tag reader and the conversions to and from the source enum. This package builds the macro and proves it on small test-only enums; applying it to production types is package 2.

Where these live: a NEW module `crates/query/shamir-query-types/src/wire/codec/` (a `mod.rs` that is a manifest only; one primary item per file). Layout limits bind: `wire/` has 7 entries today (the limit), so FIRST make room: move the three small files `change_password_secrets.rs`, `cursor_id.rs`, `record_id_string.rs` into a new subfolder `wire/scalars/` (manifest `mod.rs`), keeping every public path alive through re-exports in `wire/mod.rs` (`wire::CursorId`, `wire::ChangePasswordSecrets`, `wire::cursor_id`, `wire::change_password_secrets`, `wire::record_id_string`); grep every use in the whole workspace (`crates/`, `tests/`, benches) before the move and update `#[path]`/`mod` lines; no visibility widening (rust-guard forbids it). Tests go into `wire/tests/value_types/` (3 entries today; keep it at most 7) as new files, never an eighth entry of `wire/tests/` (it has 7).

## Evidence you start from (read it, do not copy it blindly)

The spike (UNMERGED, every test green on ubuntu, windows and macos) is in the worktree `worktrees/wire-dict-spike` on the same machine: read-only reference:
- `crates/query/shamir-query-types/src/wire/tests/value_types/wire_dict_spike.rs` (987 lines): the adapter (`IndexedKeys`, `IndexedStruct`, `IndexedTupleVariant`, `IndexedStructVariant`, the `Capture` serializer) and production probes.
- `.../wire_dict_strict_decode.rs` (448 lines): the strict decoder with its rejection tests.
- `.../wire_dict_ambiguity.rs` (629 lines): the ambiguity oracles and the `internally_tagged_wire_probe!` macro model with its round trip through the original derive.
- The report `crates/query/shamir-query-types/test-vectors/wire-dict-2a-spike-report.md` and the design section "Spike round".
These are TEST code and rough: your task is the production-quality version (docs on every public item, typed errors through `thiserror`, no `unwrap` in production paths, no `#[allow]`), with the tests the spike lacks.

## Acceptance (observed in CI, never run locally)

Tests in `wire/tests/value_types/` (new files, topic per file), for every primitive:
1. Adapter: struct with and without `skip_serializing_if`, nested struct, `Option`, tuple struct, newtype, unit / newtype / tuple / struct variants (bytes asserted exactly), dynamic-key `TMap` and `HashMap` pass through with their string keys, sequence and bytes pass through, a field with `rename` and `flatten` is reported as unsupported or passes as the design says (state which in the test and in the doc comment).
2. Strict decoder: the same values round trip through `IndexedKeys` and `StrictIds`; a named identifier is a typed error through plain struct access AND through enum struct-variant access; a positional array at a struct site is a typed error, also as an enum struct-variant payload; a signed marker with a VALID index (`d0 01`) and with an out-of-range index is a typed error; `uint8/16/32/64` index encodings of the same value are accepted; an unknown index follows design 3.2 (say which in the test).
3. Macro: the unit variant and the payload variant round trip against the ORIGINAL internally tagged derive (serialize the source enum NAMED, convert, encode, decode, convert back, compare with the original), the tag read is unsigned only, a second entry or a non-map is a typed error.
4. A negative control per primitive that FAILS for the broken implementation it targets (a doc comment names the mutant: for example "writes the variant name", "accepts a string identifier", "accepts a signed marker", "accepts a positional array").

Out of scope, do NOT touch: DTOs, `BatchOp`, the operand registry, any server, client or transport crate, the snapshot generator and the `wire_dictionary` tests, the production serializers used on the wire today (nothing may start using the new codec in this package).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran `scripts/test.sh` in a previous round had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every command through the machine-wide cargo FIFO exactly as the orchestrator's messages show (`bash <ORCH>/cg.sh env RUSTC_WRAPPER= wnice -p idle -c 50 -t 8 -m 50 -- cargo ...`; `<ORCH>` and `<WORKTREE>` are given as absolute paths in the launch message, never written into the repository); every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-query-types` (write), ONE `cargo clippy -p shamir-query-types --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. Because a move touches other crates, also run `cargo clippy` once for every other crate that imports a moved path (grep first; for example `shamir-engine`, `shamir-server`), each with its real exit code. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

Per primitive what was built (file and line), what each negative control kills, the files moved, the real gate outputs, and what is NOT done. State explicitly any production behaviour change (there must be none: nothing uses the new codec yet).
