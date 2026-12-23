# 208 - WIRE-DICT-2.2f ROOTS-AND-PUSH, design round: the grammar of the wire roots (step 6 of the package 2 plan) (task #2071)

Strategy: a NEW rush executor session `wd2x-1` on branch `wire-dict-2-roots` (forked from the merged base `wire-dict-2-base`, head `a04e5d7f0`, unless the worktree already exists). This is a DESIGN round: it writes ONE document and changes no code. Do not edit anything but the document named below.

## Why this round exists

Step 6 converts the roots that the client and the server exchange: `DbRequest` (23 variants), `DbResponse` (28 variants), the push envelopes (subscription and changefeed pushes, replication frames: find them), and every enum or struct that wraps them at the transport boundary. It is blocked by steps 3, 4 and 5 for CODE, but its DESIGN can be settled now; the owner has open questions on it (below). A wire type has a default-off thread-local wire flag: flag off is the NAMED path (string keys, today's wire), flag on is the numeric path (maps keyed by unsigned ids by declaration index, `{variant_index: payload}` for enums, a unit variant as a bare id; skipped fields keep their index; strict decoding rejects string identifiers and positional structs). The codec is `crates/query/shamir-query-types/src/wire/codec/` (`entry.rs`, `strict_ids.rs`, `indexed_keys.rs`, `external_enum.rs`), the derive is `crates/query/shamir-wire-derive` (`#[derive(WireCodec)]`, option `named_with`), and the design of record is `docs/dev-artifacts/design/wire-keyword-dictionary.md` (the "Package 2 plan", parts G, H, I; part I is binding). The type conversion steps 3 to 5 are done or in flight on other branches (their grammar documents are `docs/dev-artifacts/design/wire-dict-2-step-{3,4,5}-grammar.md` and `wire-dict-2-step-7-reply-dtos.md`; read the parts you need). Siblings running at the same time in OTHER worktrees: the conversion lines for steps 3, 4 and 5, the gate, and other design rounds; none of them touches your document.

## What must be true afterwards (acceptance: a document, checked by reading; nothing is built or run)

WRITE `docs/dev-artifacts/design/wire-dict-2-step-6-roots.md` (design only; it records no implementation and no local verification run). Required content:

1. FOR EACH ROOT TYPE: file and line, every serde attribute and every hand-written impl, the variant list with declaration index and payload shape (unit, newtype, struct), the current named wire shape (quote `file:line`), who produces and who consumes it (server handler, client, shell, napi, TypeScript client: `file:line`), and its current tests.
2. THE NUMERIC GRAMMAR of each root: ids by declaration index; the grammar of unit variants at a root (the owner question: a bare unsigned id, or `{id: nil}`, or accept both; what the strict decoder and the typed errors of `wire/codec/tests/derive/typed_error_contract.rs` say today); `where: None` and other omitted options; the named-equality of a root (a root decoded from numeric bytes and re-encoded named must equal the named original: define the oracle); the mechanism per root (the derive as it is, `named_with` as for `BatchOp`, or a hand-written pair) with the reason read from the derive's `analyze.rs`.
3. THE EXACT-BYTE ORACLE of `Execute`: hand-derived complete bytes of one `DbRequest::Execute` carrying a `BatchRequest` with one read and one insert, in named and in numeric form, stated as hand calculations, with the nested ids taken from the step documents; the list of payload types of each root that are still pending on another line and therefore closed boundaries.
4. THE DEPTH POLICY: the owner question on the `wire_decode` depth limit (the rmp default, no `MAX_FILTER_DEPTH` check in raw decode, the validator must run after decode): trace every decode entry that skips the validator and say which roots need an explicit guard; options and a recommendation.
5. A DEPENDENCY-FIRST PLAN of conversion rounds of at most five types each with the exact files, the oracle of each round, the ledger bookkeeping (read `ledger/wire_dictionary_ledger/core/{status,detector}.rs`: what proof the detector accepts today), and the test folders (7 entries at most per folder).
6. OWNER QUESTIONS with context, options and a recommendation: the unit-variant grammar at roots, the depth limit, and anything else you find. Open questions with the next file to read, ranked by the chance of a failed CI round.

EVERY factual claim about the current code carries a `file:line` that you opened in this session; a claim you did not read is not written. Hand-calculated MessagePack bytes are stated as hand calculations. Write plain direct prose and tables; no filler.

## Read first, completely

`docs/dev-artifacts/design/wire-keyword-dictionary.md` (parts G, H, I, and the sections on roots and unit variants), `crates/query/shamir-query-types/src/wire/` (find `DbRequest`, `DbResponse`, the push and replication envelopes; the snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` lists the roots), the server entry points `crates/server/shamir-server/src/engine/db_handler/handler/core.rs` and the token WS and REST decode sites, the Rust client `crates/client/shamir-client/src/client/api/request.rs`, and the codec files named above.

## What this round does NOT do

No change of any code, test, snapshot entry, shard, `hooks.txt` or other document; no cargo, npm, tsc or test command. No file other than `docs/dev-artifacts/design/wire-dict-2-step-6-roots.md`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

This round is a DESIGN round: it changes no code, so run NO cargo command of any kind (not even clippy), and write only the document named above. The only file you may create or edit is that document. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them; read the code yourself, in order of the list above, and write the document section by section as you go, so that a time-out leaves a usable partial document.

## Gates after your LAST edit

None to run. Re-open EVERY location you cite and confirm that the line still holds; fix a citation that does not before the report. Recompute every hand-derived byte string once more from the declaration order. Check the document for an absolute machine path, a drive letter or a user name: there must be none (repository-relative paths only).

## Report (twelve lines at most)

What the document decides, the options you rejected and why, the owner questions (each with context, options and your recommendation), the three open questions most likely to cause a failed CI round, and the list of claims you could not verify. A claim you did not observe is not a result.
