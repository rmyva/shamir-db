# Brief: SHL-PARAM-AREA (task #2448) - can a database reply overwrite an entry parameter of a `shamir` function?

Seen by reading only, during task #2383: a top-level `string` or `bytes` parameter of an entry seems to keep pointing into the decoder's cell area. A later database reply that contains a record or a list (`db_get`, `db_query`, `db_execute`, a stored call) could reuse that area, so `db_get(...)` followed by `return s` could return or store a wrong value. A function that returns lists would make it worse. This would be silent data corruption in user code, so find out for certain.

1. Trace the memory life of entry parameters in the emitted code and the guest runtime (`crates/wasm/shamir-lang/src/back`): where the cells of a decoded value live, when the area is reset or reused, which values are copied out. Do the same for every value that lives across a host call: parameters, locals bound to parts of an earlier reply, parts of a document, values captured across a loop iteration, nested calls and recursion.
2. Write a test for each path that would be affected, in `shamir-wasm-host` where compiled modules really run, with values whose overwriting is visible.
3. If a path is broken, fix it at the layer that owns the memory, not at the call site, and check fuel and memory limits. If nothing is broken, say why, with the code that guarantees it, and keep the tests.

Hand-check each changed emitted sequence for the balance of the operand stack on every branch.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt`, the layout gate, and one clippy run for `shamir-lang` and `shamir-wasm-host` after your last edit, through the wrapper of the launch message.

Report: one standalone message in English: the memory life of each kind of value with file and line; the verdict per path; the fix; the tests; the gates; what cannot be proved by reading.
