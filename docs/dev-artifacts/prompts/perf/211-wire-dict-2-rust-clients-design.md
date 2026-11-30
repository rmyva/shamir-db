# 211 - WIRE-DICT-3 RUST CLIENTS, SHELL AND NAPI, design round: the switch to the numeric form (task #2029)

Strategy: a NEW rush executor session `wd2x-4` on branch `wire-dict-2-clients` (forked from the merged base `wire-dict-2-base`, head `a04e5d7f0`, unless the worktree already exists). This is a DESIGN round: it writes ONE document and changes no code. Do not edit anything but the document named below.

## Why this round exists

Task #2029 (package 3): the Rust client, the server shell and the napi/Node binding send the numeric form and read numeric replies; the server still accepts both forms; the protocol version and the specification change. The napi FFI boundary (JavaScript objects into Rust) is a separate named boundary from the network wire and stays named. A wire type has a default-off thread-local wire flag: flag off is the NAMED path (string keys, today's wire), flag on is the numeric path (maps keyed by unsigned ids by declaration index, `{variant_index: payload}` for enums, a unit variant as a bare id; skipped fields keep their index; strict decoding rejects string identifiers and positional structs). The codec is `crates/query/shamir-query-types/src/wire/codec/` (`entry.rs`, `strict_ids.rs`, `indexed_keys.rs`, `external_enum.rs`), the derive is `crates/query/shamir-wire-derive` (`#[derive(WireCodec)]`, option `named_with`), and the design of record is `docs/dev-artifacts/design/wire-keyword-dictionary.md` (the "Package 2 plan", parts G, H, I; part I is binding). The type conversion steps 3 to 5 are done or in flight on other branches (their grammar documents are `docs/dev-artifacts/design/wire-dict-2-step-{3,4,5}-grammar.md` and `wire-dict-2-step-7-reply-dtos.md`; read the parts you need). Siblings running at the same time in OTHER worktrees: the conversion lines for steps 3, 4 and 5, the gate, and other design rounds; none of them touches your document.

## What must be true afterwards (acceptance: a document, checked by reading; nothing is built or run)

WRITE `docs/dev-artifacts/design/wire-dict-3-rust-clients.md` (design only; it records no implementation and no local verification run). Required content:

1. THE INVENTORY: every place in `crates/client/shamir-client`, the shell (`crates/server/shamir-server/shell/` and its connect and token paths), the `shamir-sync` crate and `crates/client/shamir-client-node` that SERIALIZES a request or DECODES a reply or a push (`file:line`, the function that calls `rmp_serde`, whether the call is `to_vec_named`, `to_vec` or `from_slice`), per transport (tcp, http, ws, unix socket, quic if present) and per handshake (token, full secure session).
2. THE SWITCH: for each place, the exact change (call `wire_encode` and `wire_decode`, or a mirrored codec helper), the selector announcement per transport (coordinate with the sibling design `wire-dict-2-decode-points.md` of branch `wire-dict-2-points`: if the file is not in your worktree, state your assumption about the selector as an explicit open question instead of inventing it), the protocol version, the compatibility window (a new client against an old server and the reverse), and what a client does when the server refuses the numeric form.
3. THE CARTESIAN TABLE: handshake x transport x language (Rust client, shell, napi, TypeScript) as a matrix with the current state and the state after the change; each empty cell is a gap with an owner task.
4. THE REPLY SIDE: how typed replies reach each reader (the 16 step 7 types and the others; read `docs/dev-artifacts/design/wire-dict-2-step-7-reply-dtos.md`), what a reader must change, and which readers pick keys out of `QueryValue` by string (those break on a numeric reply: list them all with `file:line`).
5. THE TEST PLAN with the shared byte vectors that the Rust and TypeScript clients must both pass (where they live, how they are generated from the dictionary), per-crate test folders (7 entries at most per folder), and the documents to update (`docs/guide-docs/client-server-protocol-spec/` pages: list each page and the paragraphs).
6. A DEPENDENCY-FIRST PLAN of implementation rounds of at most five items, what can start before steps 6 and 7, and the exact files per round.
7. OWNER QUESTIONS with context, options and a recommendation; open questions with the next file to read, ranked by the chance of a failed CI round.

EVERY factual claim about the current code carries a `file:line` that you opened in this session; a claim you did not read is not written. Hand-calculated MessagePack bytes are stated as hand calculations. Write plain direct prose and tables; no filler.

## Read first, completely

`docs/dev-artifacts/design/wire-keyword-dictionary.md` (the sections on clients and versions), `crates/client/shamir-client/src/` (the request API and the multiplexed session), the shell connect paths, `crates/client/shamir-client-node/src/`, `docs/guide-docs/client-server-protocol-spec/`, and the codec files named above.

## What this round does NOT do

No change of any code, test, snapshot entry, shard, `hooks.txt` or other document; no cargo, npm, tsc or test command. No file other than `docs/dev-artifacts/design/wire-dict-3-rust-clients.md`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

This round is a DESIGN round: it changes no code, so run NO cargo command of any kind (not even clippy), and write only the document named above. The only file you may create or edit is that document. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them; read the code yourself, in order of the list above, and write the document section by section as you go, so that a time-out leaves a usable partial document.

## Gates after your LAST edit

None to run. Re-open EVERY location you cite and confirm that the line still holds; fix a citation that does not before the report. Recompute every hand-derived byte string once more from the declaration order. Check the document for an absolute machine path, a drive letter or a user name: there must be none (repository-relative paths only).

## Report (twelve lines at most)

What the document decides, the options you rejected and why, the owner questions (each with context, options and your recommendation), the three open questions most likely to cause a failed CI round, and the list of claims you could not verify. A claim you did not observe is not a result.
