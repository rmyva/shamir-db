# 209 - WIRE-DICT-2.3 OPERANDS-AND-PREFLIGHT, design round: operand slots, the numeric limit preprocessor and the classification before an id-keyed insert (task #2062)

Strategy: a NEW rush executor session `wd2x-2` on branch `wire-dict-2-preflight` (forked from the merged base `wire-dict-2-base`, head `a04e5d7f0`, unless the worktree already exists). This is a DESIGN round: it writes ONE document and changes no code. Do not edit anything but the document named below.

## Why this round exists

Task #2062 (package 2.3): a registry of operand slots, a numeric preprocessor for the request limits (with a test for the avalanche of duplicate keys), and the classification before an id-keyed INSERT. Today the limits and caps are applied by string-keyed preflight code and by decode caps that count entries after duplicates collapse in an intermediate buffer; a numeric body cannot be read by a string-keyed preflight, and user data maps (record fields, filter operands, `QueryValue` payloads) must never have their keys treated as wire keywords. A wire type has a default-off thread-local wire flag: flag off is the NAMED path (string keys, today's wire), flag on is the numeric path (maps keyed by unsigned ids by declaration index, `{variant_index: payload}` for enums, a unit variant as a bare id; skipped fields keep their index; strict decoding rejects string identifiers and positional structs). The codec is `crates/query/shamir-query-types/src/wire/codec/` (`entry.rs`, `strict_ids.rs`, `indexed_keys.rs`, `external_enum.rs`), the derive is `crates/query/shamir-wire-derive` (`#[derive(WireCodec)]`, option `named_with`), and the design of record is `docs/dev-artifacts/design/wire-keyword-dictionary.md` (the "Package 2 plan", parts G, H, I; part I is binding). The type conversion steps 3 to 5 are done or in flight on other branches (their grammar documents are `docs/dev-artifacts/design/wire-dict-2-step-{3,4,5}-grammar.md` and `wire-dict-2-step-7-reply-dtos.md`; read the parts you need). Siblings running at the same time in OTHER worktrees: the conversion lines for steps 3, 4 and 5, the gate, and other design rounds; none of them touches your document.

## What must be true afterwards (acceptance: a document, checked by reading; nothing is built or run)

WRITE `docs/dev-artifacts/design/wire-dict-2-operands-preflight.md` (design only; it records no implementation and no local verification run). Required content:

1. THE OPERAND SLOT REGISTRY: list every place in the wire types where a USER-DATA value sits (a `QueryValue` or a map with data keys: insert records, update `set`, filter operands, function arguments, `$param` values, `capped_string_map` aliases, secret strings): type, field, file and line, whether its keys are dynamic data (never indexed) or protocol keywords; propose the registry (a table in the snapshot or a source-scanned list), who owns it, and the gate check that keeps it complete when a type is added.
2. THE NUMERIC LIMIT PREPROCESSOR: trace the current preflight and caps (`ops/batch/req/options/decode_caps.rs`, `wire_preflight.rs`, `MAX_FILTER_DEPTH` and the other limits: list each limit, its value, where it is checked, before or after decode); design the numeric equivalent that runs on the numeric stream BEFORE typed decode (entry counts, depth, string and binary lengths, duplicate ids), with the avalanche case written out: a body with many duplicate keys must not cost more than a bounded amount; give the algorithm, its cost bound and the exact tests (hand-built byte streams) the implementation round must contain.
3. THE CLASSIFICATION BEFORE AN ID-KEYED INSERT: trace how an insert turns data keys into interned field ids (the interner, the id-keyed record format) and what part of the wire type graph the interner sees; design where the classification of keys (protocol keyword versus data key) happens so that a numeric body cannot smuggle a data key as an id or the reverse; the failure modes and their typed errors.
4. A DEPENDENCY-FIRST PLAN of implementation rounds of at most five items with the exact files, oracles and test folders (7 entries at most per folder), the dependencies on the conversion steps 3 to 7, and what can start now.
5. OWNER QUESTIONS with context, options and a recommendation; open questions with the next file to read, ranked by the chance of a failed CI round.

EVERY factual claim about the current code carries a `file:line` that you opened in this session; a claim you did not read is not written. Hand-calculated MessagePack bytes are stated as hand calculations. Write plain direct prose and tables; no filler.

## Read first, completely

`docs/dev-artifacts/design/wire-keyword-dictionary.md` (the sections on operands, limits and the interner), `docs/dev-artifacts/design/wire-dict-2-step-4-grammar.md` (sections 5 to 7: the nested duplicate-alias cap), `crates/query/shamir-query-types/src/ops/batch/req/options/` (all of it), `crates/query/shamir-query-types/src/read/` (filter depth, `MAX_FILTER_DEPTH`), the server insert path in `crates/engine/` that interns field names, and the codec files named above.

## What this round does NOT do

No change of any code, test, snapshot entry, shard, `hooks.txt` or other document; no cargo, npm, tsc or test command. No file other than `docs/dev-artifacts/design/wire-dict-2-operands-preflight.md`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

This round is a DESIGN round: it changes no code, so run NO cargo command of any kind (not even clippy), and write only the document named above. The only file you may create or edit is that document. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them; read the code yourself, in order of the list above, and write the document section by section as you go, so that a time-out leaves a usable partial document.

## Gates after your LAST edit

None to run. Re-open EVERY location you cite and confirm that the line still holds; fix a citation that does not before the report. Recompute every hand-derived byte string once more from the declaration order. Check the document for an absolute machine path, a drive letter or a user name: there must be none (repository-relative paths only).

## Report (twelve lines at most)

What the document decides, the options you rejected and why, the owner questions (each with context, options and your recommendation), the three open questions most likely to cause a failed CI round, and the list of claims you could not verify. A claim you did not observe is not a result.
