# 450 - fixture lane M: production follower factory, explicit numeric body codec opt-in (tasks #2028 #2029 #2073)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fx-m-follower-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch) merged with the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-wire-close.md` (in your worktree), section 3 row "2c. Production follower factory" (and the path key at the top of section 1 for the abbreviations `F`, `H`, `S`, `R`, `E`). Verbatim from the report:

> 2c. Production follower factory - **required**. `H/server/server_launcher/launch.rs:584`; `F/transport/prod_factory.rs:64-85,159-188` constructs pinned TLS client via plain `Client::connect(opts)`; `F/transport/wire_source.rs:41-71` sends Hello and Pull independently via `R/client/api/request.rs:403-419`. Server embeds **named event bytes** `H/db_handler/handlers/repl_handler.rs:498-509`, follower decodes them separately (`F/follower_loop/loop_body.rs:90-94`); existing raw Pull harness writes named (`S/tests/repl/repl_pull_e2e.rs:117-143,460`); `S/tests/seed_recovery_e2e/harness/follower.rs:159-174` actually uses the factory. Outstanding acceptance: explicit opt-in at factory/lazy connect, including reconnect; preserve pin, auth, deadlines and default until rollout. Observe factory-issued Hello/Pull at each request boundary, opposite-codec calls against dual leader, nonempty publications, same event blob and applied rows/bookmark. No persistent stream codec, seed/event re-encode or protocol-version change.

Today the production follower (`LazyWireSource::connected` in `crates/server/shamir-sync/src/sync/replication/transport/prod_factory.rs`) always dials with `Client::connect(opts)` = body codec `Named`. The client already has `ConnectOptions::with_body_codec(BodyCodec)` and `Client::connect_with_body_codec(BodyCodecOptions)` (`crates/client/shamir-client/src/client/session/{options.rs,entry.rs}`), so the lane is only the factory side: carry an explicit codec choice from the factory builder into every source it builds, and dial with it, keeping `Named` as the unchanged default.

Design (additive, no breaking signature): keep `build_prod_factory(user, password, server_name, upstream_pins)` EXACTLY as it is (it delegates with `BodyCodec::Named`), add `build_prod_factory_with_codec(user, password, server_name, upstream_pins, body_codec: shamir_query_types::wire::preflight::BodyCodec)` next to it and re-export it where `build_prod_factory` is re-exported (`crates/server/shamir-sync/src/sync/replication/mod.rs`, and the `shamir_server::replication` path the server tests use; follow how `build_prod_factory` reaches `shamir_server::replication::prod_factory`). Store the codec in the shared `ReplicatorCreds` so EVERY source the factory builds (including a rebuilt one after the supervisor restarts a subscription, i.e. the reconnect case) dials with it; `LazyWireSource::connected` calls `Client::connect_with_body_codec(opts.with_body_codec(codec))` only through that single path, so the pin check, `accept_new_host`, `connect_timeout`, `request_timeout` and zeroized password handling stay exactly as today. The production launcher (`crates/server/shamir-server/src/engine/server/server_launcher/launch.rs:584`) is NOT changed and no config key is added: the default stays `Named` until the rollout decision (the owner decides the switch).

## Oracles to add (tests only, on top of the factory change)

1. Unit: a factory built with `Named` and one built with `Numeric` hand each source the codec they were given (observable without a network: a small crate-private accessor or by constructing `ReplicatorCreds`, whichever needs no production visibility widening; if a pure unit check needs a test seam, put the seam behind `#[cfg(test)]` in the module's `tests/` folder, no new `#[allow]`, no visibility widening).
2. End to end against a real dual leader (reuse the fixture of `crates/server/shamir-server/tests/seed_recovery_e2e/harness/follower.rs`, which already builds a real factory; add a new scenario file in `scenarios/` plus its `mod.rs` line, or a new file in `crates/server/shamir-server/tests/repl/` + `main.rs` line - count the folder entries yourself, at most 7): a numeric-factory follower completes Hello + Pull rounds against a leader holding a NONEMPTY publication, applies the rows, and its bookmark/applied rows equal those of the default (Named) follower of the same leader; the event blob the leader embeds stays the SAME bytes for both codecs (assert equality of the event bytes the follower received, not a re-encode). Opposite-codec calls (a Named source and a Numeric source against the same dual leader, same pins, same credentials) both succeed. Observe the codec at the request boundary through an EXISTING seam (the server sniffs the request codec and answers in kind; find how the client exposes the reply codec, e.g. in `crates/client/shamir-client/src/client/api/request.rs`, and what the e2e crate already asserts in `crates/e2e/.../numeric/native.rs`); if no existing seam shows the codec of a factory-issued Hello/Pull, DO NOT edit production code to create one: say so in the report and assert the strongest observable consequence instead (successful typed round trip on a numeric-only leader path, or server-side counters if they exist).
3. Negatives kept: a wrong pin still fails with `UpstreamKeyMismatch` on the numeric factory (the same pin policy), and the default factory still behaves byte-for-byte as before (existing tests must stay untouched and green).

## Exclusive write set

`crates/server/shamir-sync/src/sync/replication/transport/prod_factory.rs` (+ its re-export lines and its `tests/` folder), and the new test files above under `crates/server/shamir-server/tests/`. Nothing else. In particular do NOT touch: `shamir-client` (any file), `launch.rs`, `wire_source.rs` unless a one-line need appears (then say why in the report), the replication reader/producer, the typed reply carrier, the ledger, any TypeScript, any manifest.

## Hard constraints

- No dependency or version change, no tag or release, no manifest edit, no new config key, no handshake or protocol-version change, no persistent stream codec, no re-encode of seed or event bytes. Never include a secret or real key in a fixture.
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself, untracked included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening.
- Queries are built with the query builder; byte oracles are literals only where the report says frozen.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run. Re-read every changed file for imports, privacy, unused items, module paths, `cfg(test)` gating.

## Report (at most fifteen lines)

What changed (files, line counts); each oracle and what breaks it; how the codec of a factory-issued Hello/Pull is observed (or that no seam exists and what you asserted instead); the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate (expected `shamir-sync shamir-server`); what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
