# 210 - WIRE-DICT-2.5 THREE DECODE POINTS, design round: strict dispatch in the native handler, the token WebSocket loop and the bearer REST executor (task #2064)

Strategy: a NEW rush executor session `wd2x-3` on branch `wire-dict-2-points` (forked from the merged base `wire-dict-2-base`, head `a04e5d7f0`, unless the worktree already exists). This is a DESIGN round: it writes ONE document and changes no code. Do not edit anything but the document named below.

## Why this round exists

Task #2064 (package 2.5): the server decodes a request at three points, `crates/server/shamir-server/src/engine/db_handler/handler/core.rs` (native), `token_loop.rs` (token WebSocket) and `executor.rs` (bearer REST): find the exact files. Each point must dispatch strictly: a numeric body is decoded by `wire_decode` and is never retried as named on failure, a named body keeps today's path, and the choice of form is made by an explicit selector, not by trying. The same task owns the HTTP selector for a request WITHOUT a body (a GET or a status call) and the transitional rule that the server accepts both forms until the strictness step (#2031). A wire type has a default-off thread-local wire flag: flag off is the NAMED path (string keys, today's wire), flag on is the numeric path (maps keyed by unsigned ids by declaration index, `{variant_index: payload}` for enums, a unit variant as a bare id; skipped fields keep their index; strict decoding rejects string identifiers and positional structs). The codec is `crates/query/shamir-query-types/src/wire/codec/` (`entry.rs`, `strict_ids.rs`, `indexed_keys.rs`, `external_enum.rs`), the derive is `crates/query/shamir-wire-derive` (`#[derive(WireCodec)]`, option `named_with`), and the design of record is `docs/dev-artifacts/design/wire-keyword-dictionary.md` (the "Package 2 plan", parts G, H, I; part I is binding). The type conversion steps 3 to 5 are done or in flight on other branches (their grammar documents are `docs/dev-artifacts/design/wire-dict-2-step-{3,4,5}-grammar.md` and `wire-dict-2-step-7-reply-dtos.md`; read the parts you need). Siblings running at the same time in OTHER worktrees: the conversion lines for steps 3, 4 and 5, the gate, and other design rounds; none of them touches your document.

## What must be true afterwards (acceptance: a document, checked by reading; nothing is built or run)

WRITE `docs/dev-artifacts/design/wire-dict-2-decode-points.md` (design only; it records no implementation and no local verification run). Required content:

1. FOR EACH OF THE THREE POINTS: file and line of the decode call, what bytes or text it receives (framing, content type, size caps), what it does with a failure, which limits run before and after decode, which metrics and audit events it emits, who calls it, and its tests.
2. THE SELECTOR: propose how the form of a request is announced on each transport (a handshake parameter, a content type or header, a first-byte marker, a version in the framing): compare the options with their failure modes (a named body that happens to look numeric, a numeric body mis-sent to an old server), pick one per transport with a recommendation, and say what the protocol version bump and the handshake carry (read `docs/guide-docs/client-server-protocol-spec/` for the transport specifications and the SCRAM handshake v2 which just changed; the owner's remark: there are two handshakes, token and full secure session, and several transports, tcp, http, ws, unix socket; every language should support the whole table handshake x transport).
3. STRICT DISPATCH: the exact control flow per point after the change; the typed errors a client sees for each failure class (use the classes of `wire/codec/tests/derive/typed_error_contract.rs` and the server error mapping); the rule that a numeric failure never falls back; the interaction with the decode caps and the depth guard.
4. THE TEST PLAN: one real-path test per decode point and per form (named ok, numeric ok, numeric malformed, wrong selector), written as a table with the expected typed outcome, and where each test lives (7 entries at most per folder; e2e belongs to the `shamir-e2e` crate).
5. A DEPENDENCY-FIRST PLAN of implementation rounds of at most five items; what can start before step 6; the exact files per round.
6. OWNER QUESTIONS with context, options and a recommendation; open questions with the next file to read, ranked by the chance of a failed CI round.

EVERY factual claim about the current code carries a `file:line` that you opened in this session; a claim you did not read is not written. Hand-calculated MessagePack bytes are stated as hand calculations. Write plain direct prose and tables; no filler.

## Read first, completely

`docs/dev-artifacts/design/wire-keyword-dictionary.md` (the sections on the server decode points and mirroring), the server crates `crates/server/shamir-server` and the transports `crates/net/` (find the three decode points), `crates/engine/shamir-db/src/shamir_db/execute/` entry for a decoded request, `docs/guide-docs/client-server-protocol-spec/`, and the codec files named above.

## What this round does NOT do

No change of any code, test, snapshot entry, shard, `hooks.txt` or other document; no cargo, npm, tsc or test command. No file other than `docs/dev-artifacts/design/wire-dict-2-decode-points.md`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

This round is a DESIGN round: it changes no code, so run NO cargo command of any kind (not even clippy), and write only the document named above. The only file you may create or edit is that document. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them; read the code yourself, in order of the list above, and write the document section by section as you go, so that a time-out leaves a usable partial document.

## Gates after your LAST edit

None to run. Re-open EVERY location you cite and confirm that the line still holds; fix a citation that does not before the report. Recompute every hand-derived byte string once more from the declaration order. Check the document for an absolute machine path, a drive letter or a user name: there must be none (repository-relative paths only).

## Report (twelve lines at most)

What the document decides, the options you rejected and why, the owner questions (each with context, options and your recommendation), the three open questions most likely to cause a failed CI round, and the list of claims you could not verify. A claim you did not observe is not a result.
