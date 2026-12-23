# Brief: PASSWORD-KEYS (task #2437) - a password change says explicitly what happens to the login keys

OWNER DECISION (2026-12-22): whoever changes a password must state explicitly what to do with the user's login keys. It is a mandatory flag. There is no default anywhere: not in the wire, not in a client, not in the shell, not in the documentation's examples.

Context: keys now survive a password change. A person who used a stolen session to add an own key would keep access after the victim changes the password, and nothing would tell the victim.

## Goal

1. Wire: `DbRequest::ChangePasswordVerify` gets a mandatory member with two values, "keep the active keys" and "revoke all active keys" (a small enum of its own with numeric ids, not a boolean, so that a reader of the code sees the meaning). A request without it, or with an unknown value, is refused by the decoder like any other malformed request; the password stays unchanged. Follow the rules of the numeric wire: dictionary, generated TypeScript ids, slot manifest, scan snapshots and shared vectors for both values and for the refusals. Nothing is released yet, so there is no compatibility form.
2. Server: `keep` behaves as today (the active keys move to the new epoch); `revoke` marks every active key revoked in the SAME atomic batch as the new password. All sessions of the user end in both cases, as today, also when the caller logged in with a key. Read `epoch_change.rs` for the two staging helpers. A failure leaves both the old password and the keys. The audit records the choice and, for `revoke`, how many keys were revoked. `update_credentials` has other callers (look): each states its choice explicitly, too.
3. Clients: the Rust SDK, the TypeScript client and the Node binding take the choice as a required argument with telling names; in TypeScript and Node a missing or unknown value is refused at run time before anything is sent, because plain JavaScript callers have no type checker. The shell: if it can change a password, the flag is mandatory and its absence is an error that explains both values; never a silent default. If it cannot, do not add a command, just say so.
4. Documentation: protocol pages, operations guide, client READMEs: what each value does, and the advice: after a suspected break-in revoke; for a routine change keep, and look at `key list`.
5. Tests: both values end to end in Rust (old password dead, new one works, sessions ended; `keep`: the key still logs in and its session sends a request; `revoke`: the key is refused and listed as revoked); a missing flag is refused and changes nothing; an injected storage failure changes neither password nor keys; unit tests of the three clients; every existing caller and test updated with an explicit choice. The live TypeScript and Node suites that change a password are updated as well.

## Not yours

Another lane (#2436) works on the same branch base: grant size and IPC limits, authority default, name normalization, first-frame classification, reconnect identity, live key-login tests. A third lane fixes the lowering of requests in the TypeScript wire-dict adapters. Keep edits there narrow and do not reformat. `.github/**` and `scripts/ci/**` are not yours.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: run `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the merged branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message; live suites do not run here. Generated files are produced the way their header says if that needs no cargo; otherwise edit them by hand exactly as the generator would, and say so.

Report: one standalone message in English: the wire form (ids, names), the change per goal item (file and line), public API of each client, the tests and why they fail without the change, the gates you ran, what is open.
