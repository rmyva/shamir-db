# 434 - parallel logical import: one memory budget and the real failure cause (#2229, #2230)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `imp-mem-2210`, based on upstream master plus one cherry-picked commit (the bounded `.owner` read, already done by the orchestrator: do not touch `stage/dir.rs` or `stage/tests/cleanup/`). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why (both findings are CONFIRMED by the orchestrator reading master `ada4fa1f6`)

File: `crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_import/load/parallel.rs` (356 lines). Read it completely first, then `load/record.rs` (where `LogicalImportError::RecordTooLarge` is created) and `load/tests/parallel_tests.rs`.

### Finding A (#2229): memory of the parallel import grows with the number of repositories
The demultiplexer keeps one `pending: Vec<RecordItem>` per repository in `RepoChannel` and only sends a chunk to a worker when that repository reaches `CHUNK_RECORDS` (256) or `CHUNK_BYTES` (4 MiB). The remainders below those thresholds stay in memory until the WHOLE artifact has been read (the flush loop after the read loop), so with many repositories the peak is about (number of repositories) x (almost one chunk). The worker channels are bounded, but the data collected BEFORE sending is not bounded in total. In addition `logical_value_bytes` ignores `item.raw_key`, counts only `item.value`, and returns the constant 16 for every variant it does not list (`Set`, `Big` and others), so a hostile or just large `Set`/`Big` value is accounted as 16 bytes.

Required behavior:
1. ONE global budget of bytes not yet sent to a worker, across all repositories (a constant, for example `MAX_UNSENT_BYTES = 4 * CHUNK_BYTES`; document the choice in one comment). When adding a record would push the global total over the budget, send pending chunks (the largest pending first, or all of them: pick one rule, keep repository order and per-repository dump order intact) until the total fits, awaiting the bounded channel as today (backpressure, no deadlock: the worker keeps draining its own queue).
2. The per-record accounting counts the key as well as the value, plus a fixed per-record overhead, and covers EVERY `LogicalValue` variant (read the enum in `shamir-sync`, `replication_seed`: list all variants explicitly, no wildcard that returns a constant; nested containers recurse with their lengths). A record is never accounted as zero.
3. The per-repository thresholds and the per-repository FIFO/one-worker rule stay exactly as they are (the transaction, interner, duplicate and order invariants must not change).
4. Observability for the test: add the peak of unsent bytes to `ParallelLoad` (a plain counter updated where bytes are added; no atomics needed, the demultiplexer is one task) and surface it next to `peak_staged_bytes` only where that is already reported, without changing any wire or on-disk format.

### Finding B (#2230): the real cause of a worker failure can be replaced by a queue-state message
When a worker has already finished with an error (for example `LogicalImportError::RecordTooLarge`), its receiver is dropped; the next `send` to that worker fails and the demultiplexer records `failure.get_or_insert(record::load("record loader for '<repo>' stopped accepting chunks"))`. The join loop later receives the worker's real typed error but also uses `get_or_insert`, so the generic queue message wins and the operator never sees the cause. Which message appears depends on whether another chunk was sent after the worker died.

Required behavior: a closed queue is only a SIGNAL to stop reading; the failure reported to the caller is the first worker RESULT (the typed error, or the join error), and the generic "stopped accepting chunks" message is used only if every worker returned Ok (or in the demultiplexer's own read failure case, which keeps precedence as today when it happened first). Implement this by recording the queue-closed state separately from `failure` (for example a `queue_closed: Option<String>` that is used only if no worker produced an error) and by letting the worker error replace a queue-state failure. Both send sites (the read loop and the final flush) must follow the same rule.

## Tests (CI oracles, in `load/tests/`; the folder has room for one more file, or extend `parallel_tests.rs` if it stays under 1000 lines)

- Budget: a fixture with MANY small repositories (more repositories than workers, each below the chunk thresholds, together well above the global budget) must finish with the recorded peak of unsent bytes at or below the budget plus one record (assert the counter, not wall time), and every record must be loaded (count and per-repository order). A second case with one large repository and `Set`/`Big` values proves the accounting is not a constant 16. The oracle must fail if the global budget is removed (the peak then equals the sum of the remainders).
- Accounting unit tests for `logical_value_bytes` (or its replacement): keys counted, each variant non-trivial, nested containers recurse.
- Cause: several chunks for ONE worker where the first chunk makes the worker fail with `RecordTooLarge` (use the existing injected-fault or cap mechanism of the tests; read `parallel_tests.rs` first): the returned error must be `RecordTooLarge` (match the typed variant), never the queue message, whatever the chunk timing. The oracle must fail with the old `get_or_insert` order.
- Each oracle must fail when the behavior it pins is broken; a test that cannot fail is not delivered. Tests go in `tests/` folders per CLAUDE.md, no inline `#[cfg(test)] mod`. Respect the layout limits (at most 7 entries per folder, at most 1000 lines per file; `parallel.rs` is 356 lines, split along its seams into a sibling file if you would pass 1000).

## Do not touch

`stage/**` (the `.owner` fix and its tests are done), the dump/artifact format, wire IDs, the worker count constants, other crates' APIs beyond reading `LogicalValue`'s variants. No dependency or version change.

## Hard constraints

- No dependency or version change (no crate, npm package, action, tool or image pin), no tag or release. Where the work seems to need one, say so in the report and stop that part.
- Where a test that already exists pins the OLD behavior, turn it into the new oracle and say so; never delete a case or weaken an assertion silently.
- No machine paths in any file you write.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for the crates you name), no npm, no test run, no git mutation (the orchestrator commits). Re-read every changed file at the end for imports, privacy, unused items, module paths and `cfg(test)` gating, because CI cannot show them early.

## Report (at most fifteen lines)

What changed (files, line counts); each CI oracle and what breaks it; deviations from the brief with evidence; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-server.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
