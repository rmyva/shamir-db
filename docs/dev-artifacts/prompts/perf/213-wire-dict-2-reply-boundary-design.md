# 213 - WIRE-DICT-2.4 SERVER CODEC AND REPLIES, design round: the typed reply boundary, one encode_reply with the codec of the request, the delivery cache and the mirroring of replies (task #2063 and #2072)

Strategy: a NEW rush executor session `wd2s7-2` on branch `wire-dict-2-reply` (forked from the merged base `wire-dict-2-base`, head `a04e5d7f0`, unless the worktree already exists). This is a DESIGN round: it writes ONE document and changes no code. Do not edit anything but the document named below.

## Why this round exists

Round 1 of step 7 (`docs/dev-artifacts/design/wire-dict-2-step-7-reply-dtos.md`, committed on this branch) found that every one of the 16 reply types is produced today as a hand-built named `QueryValue` projection, so no numeric form can reach a client without a TYPED reply boundary; its question P1 is: what is the real typed payload boundary of the QueryValue-backed admin results? This round answers it and settles task #2063 (package 2.4): the root grammar of replies, an HTTP selector for a request without a body, ONE `encode_reply` that encodes a reply in the codec of the REQUEST (a mirrored reply), the split of the delivery (idempotent redelivery) cache by codec, the mirroring of replies, pushes and replication. A wire type has a default-off thread-local wire flag: flag off is the NAMED path (string keys, today's wire), flag on is the numeric path (maps keyed by unsigned ids by declaration index, `{variant_index: payload}` for enums, a unit variant as a bare id; skipped fields keep their index; strict decoding rejects string identifiers and positional structs). The codec is `crates/query/shamir-query-types/src/wire/codec/` (`entry.rs`, `strict_ids.rs`, `indexed_keys.rs`, `external_enum.rs`), the derive is `crates/query/shamir-wire-derive` (`#[derive(WireCodec)]`, option `named_with`), and the design of record is `docs/dev-artifacts/design/wire-keyword-dictionary.md` (the "Package 2 plan", parts G, H, I; part I is binding). The type conversion steps 3 to 5 are done or in flight on other branches (their grammar documents are `docs/dev-artifacts/design/wire-dict-2-step-{3,4,5}-grammar.md` and `wire-dict-2-step-7-reply-dtos.md`; read the parts you need). Siblings running at the same time in OTHER worktrees: the conversion lines for steps 3, 4 and 5, the gate, and other design rounds; none of them touches your document.

## What must be true afterwards (acceptance: a document, checked by reading; nothing is built or run)

WRITE `docs/dev-artifacts/design/wire-dict-2-reply-boundary.md` (design only; it records no implementation and no local verification run). Required content:

1. THE BOUNDARY DECISION: read `DbResponse`, `QueryRecord`, `QueryValue` and the server reply path (`crates/server/shamir-server/src/engine/db_handler/handler/core.rs` and the response serializers) and the 16 producers of the step 7 document; compare at least three designs (typed variants in `DbResponse` per reply family; a typed envelope that carries the DTO and falls back to `QueryValue` for the rest; a codec-aware `QueryValue` bridge that numbers known keys) on: bytes on the wire, the named bytes that old clients read and must keep reading, the number of producers and readers to change, the interaction with `capped_string_map` and dynamic data keys, the persisted migration forms, and the typed-error classes; recommend one with the exact types and their ids.
2. `encode_reply`: the single function that encodes any reply in the codec chosen by the request; its signature, where the codec of a request is stored per connection or per request, how pushes and replication frames choose their codec (they have no request), and the failure behavior; list every current encode site of a reply with `file:line` (these all become calls of the one function).
3. THE DELIVERY CACHE: find the cache of replies kept for redelivery or idempotence (search for the request-id keyed reply cache), what it stores (bytes or values), and how it must be keyed or split when the same request id can arrive in two forms; the compatibility during the transitional window.
4. MIRRORING AND PUSHES: the rule that a numeric request gets a numeric reply and a named request a named reply; subscriptions, changefeed pushes, replication frames and the step 6 envelopes; the cases where a server initiates a message; the HTTP selector for a request without a body (a GET or a status call): the options (a header, a query parameter, a content negotiation) with a recommendation.
5. WHAT THIS CHANGES IN STEP 7: update the five-round plan of the step 7 document in a new section of YOUR document (do not edit the old file): which of the 16 types become convertible, in which order, with which producer and reader change; which stay pending and what the owner must decide (`SeedRepositoryStatus` has no producer; the migration replies carry a binary checksum as `Bin` where the DTO has an array of 32 integers and an in-flight field that the DTO lacks).
6. OWNER QUESTIONS with context, options and a recommendation; open questions with the next file to read, ranked by the chance of a failed CI round; a dependency-first plan of implementation rounds of at most five items with the exact files and oracles.

EVERY factual claim about the current code carries a `file:line` that you opened in this session; a claim you did not read is not written. Hand-calculated MessagePack bytes are stated as hand calculations. Write plain direct prose and tables; no filler.

## Read first, completely

`docs/dev-artifacts/design/wire-dict-2-step-7-reply-dtos.md` (all of it), `docs/dev-artifacts/design/wire-keyword-dictionary.md` (the sections on replies, mirroring and the delivery cache), `crates/query/shamir-query-types/src/wire/` (`DbResponse` and the envelopes), the server crates (reply encoders, the reply cache, the push paths), and the codec files named above.

## What this round does NOT do

No change of any code, test, snapshot entry, shard, `hooks.txt` or other document; no cargo, npm, tsc or test command. No file other than `docs/dev-artifacts/design/wire-dict-2-reply-boundary.md`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

This round is a DESIGN round: it changes no code, so run NO cargo command of any kind (not even clippy), and write only the document named above. The only file you may create or edit is that document. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them; read the code yourself, in order of the list above, and write the document section by section as you go, so that a time-out leaves a usable partial document.

## Gates after your LAST edit

None to run. Re-open EVERY location you cite and confirm that the line still holds; fix a citation that does not before the report. Recompute every hand-derived byte string once more from the declaration order. Check the document for an absolute machine path, a drive letter or a user name: there must be none (repository-relative paths only).

## Report (twelve lines at most)

What the document decides, the options you rejected and why, the owner questions (each with context, options and your recommendation), the three open questions most likely to cause a failed CI round, and the list of claims you could not verify. A claim you did not observe is not a result.
