# Common rules of the audit repairs (every brief includes this file)

Strategy: parallel sub-agents of type `sm`, one worktree and one task each. The orchestrator commits, pushes and lands.

## Boundaries

- Work only inside the worktree named in your prompt. Read the reports and task text you are pointed at, change nothing outside.
- ⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. To move a file, create the new one and delete the old one with the shell.
- No commit, push, pull request, issue or other write to GitHub. No version change of the project or of a library, no new dependency without a word in your report.
- No machine paths (drive letters, home folders), user names or e-mail addresses in repository files.
- Kill a process only by the PID of your own child, never by image name.
- Do not start further agents.

## Compile / build / test policy (verbatim, highest priority)

Compilation, builds and tests run on GitHub CI, not on this machine. Banned: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t`/`tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, `npm`/`tsc`/`vitest` builds and test runs, WASM builds, e2e harnesses. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

`check` and `clippy` go through the machine-wide queue and the shared target folder named in your prompt, always with `run_in_background: true`, never with a bare `&`, never followed by `sleep` or polling: end the step and wait for the notification. The queue serves one cargo at a time and is slow: first write everything, read every changed file for the whole class of error (imports, module paths, privacy, `cfg(test)`, unused items), then lint once with `--keep-going`, repair everything it names, lint again.

## Method

1. For each finding: open the code and confirm it. A finding that does not hold is reported with the evidence and not "repaired".
2. Write the regression test together with the repair. State for each test why it fails on the old code. Tests check behaviour, not wording; no sleeps as synchronisation; seeds are fixed and printed on failure.
3. Repair at the narrowest layer that owns the defect. No drive-by refactoring, no new option the finding does not need. Look for the same defect next to the one named.
4. A change of client behaviour is made in all clients: Rust, TypeScript, Node.
5. `CHANGELOG.md` under `[Unreleased]`: what was wrong for a user and what holds now, "Breaking:" where it applies. No recipe for an attack: these are public repositories. Correct the guide and `KNOWN_LIMITATIONS.md` where they say otherwise.
6. Follow `CLAUDE.md`: at most 7 entries per folder and 1000 lines per file, tests in `tests/`, imports at the top, `mod.rs` holds re-exports only, short comments, queries through the builder, no `std::sync::Mutex` on hot paths.

## Final message

Task id; per finding: confirmed or not, what changed (`path:line`), the test and why it was red; commands you ran with their real result; what is unfinished or unsure; questions for the owner in plain words. Do not claim what you did not check.
