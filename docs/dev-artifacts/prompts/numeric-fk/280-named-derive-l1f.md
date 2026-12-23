# Brief: NAMED-REMOVAL L1-F (task #2280) - the derive and the codec lose the named form

Read first: `docs/dev-artifacts/reports/2026-12-21-plan-named-removal.md` (section 4, row L1-F) and `2026-12-21-decisions-named-removal.md`. The numeric wire is the only wire. Steps L0-A..E and L1-A..E have landed in `master`; this is L1-F. The next step, L2-G (deleting `BodyCodec`, `sniff_root` and the codec parameters), is NOT yours.

## Goal

1. `crates/query/shamir-wire-derive`: `WireCodec` emits numeric `Serialize`/`Deserialize` only. Remove the hidden `__WireCodecRemote*` enum, the `is_wire_mode` guards, `named_with`, `remote_attrs` and everything that exists only for them. `#[wire_codec(named_with = ...)]` becomes an unsupported attribute (compile error, with a test). A container `#[serde(...)]` attribute that only shaped the named form (`remote`, `tag`, `content`, `untagged`, `rename_all`) no longer has an effect: reject it with a clear error, remove it from the 14 production enums, and keep `deny_unknown_fields`, which still applies to payload structs. Check what variant and field attributes (`rename`, `alias`) still do in the payload structs before you touch them: numeric bytes and accepted input must not change.
2. `crates/query/shamir-query-types/src/wire/codec`: remove `is_wire_mode`, `with_named_mode`, `WIRE_MODE` and its guards; `external_enum!` loses its mode refusal and `EXTERNAL_ENUM_OUTSIDE_WIRE_MODE`. `is_network_admission` / `NETWORK_ADMISSION` STAY: they carry the artifact refusal.
3. `wire/scalars/checksum32.rs`: always the numeric array form on encode. Decode keeps accepting what the numeric wire accepts today.
4. `wire/preflight/reply/db_response_named.rs` is deleted together with its hooks in `db_message.rs` and `db_response_codec.rs` (including the helper that decodes named payloads, if nothing else uses it).
5. Update the comments that describe two modes, in Rust and in the three TypeScript files that mention `is_wire_mode()` (comments only there).

## What must not change

- Numeric bytes and numeric refusals: `numeric_vectors.json`, `wire-dictionary.json` and every numeric golden stay byte for byte identical.
- Local persistence. The orchestrator found no production code that writes one of the 14 derived enums through a non-numeric serializer, except the size estimate in `crates/engine/shamir-engine/src/query/batch/runner/result_size.rs`, which goes through `query_value_serializer` (map keys become strings there). VERIFY this yourself: follow every production `to_vec_named`, `serde_json::to_*`, `rmp_serde::to_vec` and `to_qv` whose value can contain `ResourceRef`, `GroupRef`, `ActivityRow` and its page, `NumDto`, `ListOp`, `SchemaMigrationOp`, `SchemaMigrationAdminOp`, `VisibilityState`, `VisibilityWait`, `Pagination`, `Temporal`, `DbRequest`, `ReplRequest`, `ReplResponse`, `DbResponse` or a `checksum32` field (journals, receipts, audit details, shell JSON output, node binding). Anything found is reported with file and line; if removing the named form would change bytes on disk or operator-visible output, STOP that item and report it instead of guessing.

## Tests and the ledger

Many tests of `shamir-query-types` (and some of dependents) encode these types with `rmp_serde::to_vec_named` or `serde_json` to check the named form. A test whose only subject is the named form is removed. A test of a real contract that merely used the named form as transport moves to `wire_encode`/`wire_decode`. Tests that prove a NAMED body is REFUSED stay and must still refuse. The source scanners under `src/wire/tests/wire_dictionary/` (ledger, scan, removal register) know the shapes `WireCodec` + `remote = "Self"` and `named_with`: teach them the new shape without weakening a check, and keep their mutation controls meaningful. In `removal_register/named_surface.txt` retire the `wire-mode-global` selector row (rows are never deleted), lower the selector counter and the `[tokens]` lines to the observed values, and nothing else: the remaining rows belong to L2-G and L4-I.

## Gates after your last edit

`cargo fmt`, then clippy for `shamir-wire-derive`, `shamir-query-types`, `shamir-query-builder`, then `cargo clippy -p shamir-engine -p shamir-db -p shamir-sync -p shamir-client -p shamir-server -p shamir-e2e --all-targets -- -D warnings`, then the layout gate. Tests cannot be run here, so for every changed test compute the expected value by reading the code.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

## Report

One standalone message in English: what changed per goal item (file and line); the result of the persistence check; the list of removed tests with reasons and of tests moved to the numeric form; every gate with its exit code and whether it ran after the last edit; what is open or cannot be proved by reading. Never write "done" while an item is open.
