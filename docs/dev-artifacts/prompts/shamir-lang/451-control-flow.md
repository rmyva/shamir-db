# Brief: SHL-CONTROL-FLOW (task #2451) - nested control flow of the `shamir` language compiles and runs correctly

CI of the fork pull request 336 failed in `sem::check::builtins::scalar::tests::compile_tests::block_opening_and_nested_arguments_lower` with `InternalInvariant("set_current onto terminated block")`. All paths below are under `crates/wasm/shamir-lang/src/back/`.

Confirmed by reading: `lower_while` (`lower/stmt.rs`) lowers the condition into the loop header and later terminates the HEADER. A condition with `&&`, `||` or `?:` opens blocks and has already terminated the header, so no `while` with such a condition compiles. The defect is older than the pull request. The emitter (`emit/scalar/control.rs`, `emit_chain`) also takes the `BranchIf` of a loop header for the exit test of the loop, so repairing only the lowering would produce a wrong module.

Suspected by reading, not observed; confirm or refute each with the exact block graph:

1. `emit_chain` follows a `Branch` to the join of an OUTER `if` and emits that join inside the `then` arm; the `else` arm then finds it already emitted, and the code after the `if` is missing on the `else` path (`if (a) { if (b) {..} else {..} x } else { y } z`; also a conditional or `&&` inside an arm).
2. A loop inside an arm: the arm falls into the loop header while the other arm falls into the join ("if arms disagree on the join"), or, without `else`, the loop is emitted after the `if` and runs on both paths.
3. The exit of a loop is chosen by the larger block index; check that nested loops, `break` and `continue` inside nested `if`s and early `return` keep it right.

## Goal

1. A lowering and an emitter that are correct for every nesting of `if`, `else`, `while`, both `for` forms, `break`, `continue`, `return`, `fail`, `&&`, `||`, `?:` and calls with such arguments, not a patch for the one failing test. Prefer a structured design in which the join of an `if` and the exit and header of a loop are explicit facts of the IR (recorded by the lowering, checked by the verifier) instead of being guessed from block numbers and arm terminators. Keep the output deterministic, the limits, the fuel charges and the depth checks. No recursion in the compiler that the source can drive without a limit.
2. The IR verifier refuses a graph that the emitter cannot express, so that a future mistake is a compile error and never a wrong module.
3. Tests that EXECUTE compiled modules through the host (`crates/wasm/shamir-wasm-host/src/tests/runtime/lang/`): a table of nestings with inputs that take every path and results that prove which statements ran and how often (an accumulator string or number), and a deterministic generator of small nested programs with a fixed seed whose expected result comes from an independent interpreter written in the test. Bound the number of programs so that the test takes seconds. Compile-level tests for the block graphs live beside the code.
4. State clearly, for each shape, whether the present compiler refused it, trapped or returned a WRONG RESULT without an error. A wrong result goes first in your report.
5. If the shape of emitted modules changes, follow it in the golden or byte tests with the reason; the import set and the ABI do not change.

## Not yours

`emit/core/abi.rs` parameters (task #2448, already in your base), the scalar builtin table, strings, lists and lambdas (task #2383), everything outside `shamir-lang` and the language tests of `shamir-wasm-host`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the two crates, the layout gate, and at the very end ONE clippy of `shamir-lang` and `shamir-wasm-host` with the command of the launch message; it waits in a queue, that is normal.

Report: one standalone message in English: the verdict for every suspicion with evidence, the design, files changed, tests and which of them fail without the change, the commands you ran with their real results, open doubts.
