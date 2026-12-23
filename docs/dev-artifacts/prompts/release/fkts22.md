Lane of the field-id wire program (numeric FieldId/OpSlot/ScopeTable; the design docs/dev-artifacts/design/field-id-wire.md is the oracle, read section A and the sections your task names). THIS worktree is based on the integration head numeric-fk-int-2210, which compiles and passes fmt, clippy -D warnings --all-targets and the TypeScript typecheck. The last full local TS test run of this head (62 failed of 3145 tests, 26 of 211 files) is the evidence for your task; the last full GitHub CI run (on an older head) was red. Nothing can be executed locally (build/test commands are banned): you work from source, the design and the log excerpts in your brief.
OWNER DECISION: backward compatibility may be broken freely. The Rust numeric codec/DTOs (crates/query/shamir-query-types/src/wire/**, ops/**, read/**) are authoritative over the shared vector JSON and over the TS side; adapt BOTH implementation and tests; never weaken an assertion; never raise a timeout to hide a hang. Slot rules already decided: op slots are ZERO-BASED per body in declaration order, nested bodies number their own ops from 0 (child-local); BindingSlot is per-sub-batch zero-based in bind declaration order and a single for-each binding is slot 0; an alias that is itself a decimal number is refused at lowering with a typed error naming the alias.
FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; where it names rows of the shared vector JSON (crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json) or entries of docs/guide-docs/client-server-protocol-spec/wire-dictionary.json, only those rows/entries are yours. Everything else, including crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/*.gen.ts unless your brief names it, is READ-ONLY. Other lanes run in parallel on disjoint write sets: if you need a change outside yours, say so in the final report instead of making it.
TIME BOX: about 45 minutes. Finish with the final message (changed files, what each proves, residual failures, owner questions).
LANE fkts22 - token HTTP and token WebSocket transports on the numeric wire (tasks #2341, #2351).
WRITE SET: crates/client/shamir-client-ts/src/entry/** (token-client.ts, token-db.ts, token-response.ts, entry/ws/**, their __tests__), src/core/protocol/token/** (http.ts, ws.ts, transport.ts and tests), src/platform/connect/** (public-connect.test.ts and the connect code). Not yours: everything else.
BACKGROUND: nine tests fail with `TokenTransportError: Token HTTP request failed` (core/protocol/token/http.ts: thrown for a non-OK status or an unparsable body) or `Invalid token response` (entry/ws/token-lifecycle.ts: a received frame could not be decoded): src/entry/__tests__/token-client.test.ts (5 tests), src/entry/ws/__tests__/token-execute-wire.test.ts (1, "decodes numeric query requests without issuing an interner operation"), src/platform/connect/__tests__/public-connect.test.ts (3). The fake token servers of these tests reply in the OLD shape, or the client now needs a field-name dictionary that the fake never delivers: since the numeric wire, `executeWithDictionary` (core/support/dictionary/dictionary-execute.ts) bootstraps a repo without a delivered dictionary with ONE op-60 dump through the transport and FAILS CLOSED when there is no transport/dump. Read docs/dev-artifacts/design/field-id-dictionary-delivery.md for what token clients must do (dictionary at authorization, op 60/61 over the token transports) and decide from the code which of the two causes each test hits.
TASK: for each of the nine tests find the real cause and fix it: make the fake servers speak the numeric wire (numeric request frames decoded, numeric DbResponse/QueryRecord replies, a dictionary snapshot delivered the way the design prescribes) and, where production token code is wrong against the design (for example it never delivers or requests the dictionary, or refuses a numeric reply it must accept), fix the production code. Never weaken an assertion, never raise a timeout. If the design needs a SERVER change (the Rust token endpoints) say so in the report instead of inventing a client-only workaround.
MUST STAY GREEN (measured before/after): tsc --noEmit; every passing test under src/entry, src/core/protocol, src/platform, src/login.
REPORT (12 lines): per test the cause and the fix, production changes, what remains and why (owner questions).
LOG EXCERPTS (failing tests of the integration head, local vitest run; first lines of each failure message):
### src/entry/__tests__/token-client.test.ts
- TEST:  Token HTTP client pings and executes through one POST with builder batch and normalized URL
    Token HTTP request failed
- TEST:  Token HTTP client places normalized visibility waits on execute requests and supports bounded bigint versions
    Token HTTP request failed
- TEST:  Token HTTP client allows builder transactions and forwards db helpers through bound executions
    Token HTTP request failed
- TEST:  Token HTTP client accepts nested for-each and sub-batch operations
    Token HTTP request failed
- TEST:  Token HTTP client retains builder updates and posts the update condition
    Token HTTP request failed
### src/entry/ws/__tests__/token-execute-wire.test.ts
- TEST:  token WebSocket execute wire shape decodes numeric query requests without issuing an interner operation
    Invalid token response
### src/platform/connect/__tests__/public-connect.test.ts
- TEST:  public connect contract selects Node HTTP from scheme and runs ping/query requests through REST
    promise rejected "TokenTransportError: Token HTTP request f… { …(5) }" instead of resolving
- TEST:  public connect contract uses explicit Node WS and never sends HTTP requests
    promise rejected "TokenTransportError: Invalid token respon… { …(5) }" instead of resolving
- TEST:  public connect contract connects in browser over HTTP and WS using normalized string tokens
    promise rejected "TokenTransportError: Token HTTP request f… { …(5) }" instead of resolving

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
