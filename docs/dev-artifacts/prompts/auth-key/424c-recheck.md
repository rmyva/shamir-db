# Brief: AUTH-SECURITY-RECHECK (task #2424) - are the review findings really closed?

Two independent reviews of this branch said "do not land". Three lanes then fixed the findings: `429-fix-directory.md`, `430-fix-connection.md`, `432-fix-clients.md` next to this file name every finding and every decision. You did not write any of it. Trust neither the briefs, the commit messages, the comments nor the tests: follow the code.

READ ONLY: edit nothing, create no file, run no cargo, npm or test command, no mutating git command, no sub-agents. The change since the reviews is `git diff 9162d67ad...HEAD` (it also contains a merge of `master`; ignore `crates/wasm` and the language work); the whole branch is `git diff origin/master...HEAD`.

1. For EVERY numbered item of the three briefs: closed, partly closed or open, with the code that shows it and an attempt to defeat the fix.
2. New holes the fixes may have opened. Look hard at: the borrowed frame reader (bounds, canonical form, strictness equal to before, buffers reused after the proof); the superseded-connection signal and its races with running requests, revocation and shutdown; keys re-stamped to a new epoch (can a revoked, quarantined or concurrently added key come back?); quarantine release (crash between any two writes, password on stdin, the bootstrap-token record); `replace_verifier` (who can reach it?); the enrollment transcript against the real client signers in Rust, shell and TypeScript, byte by byte; the authority default of each client against the server.
3. In TypeScript the comparison of the activation grant's `internal_identity` with `auth_ok.session_id` was removed, because the server grants a separate family identity. Is anything lost? Is the activation challenge still bound to the signed session id?
4. `auth_ok` no longer carries dictionaries; the grant does. Does any client still expect them in `auth_ok`? Which other frame can outgrow a limit its reader sets (grant, reconnect grant, IPC, browser)?
5. Every login path (password, bootstrap token, key, reconnect) in every client (Rust, shell, TypeScript, Node): name the test that logs in AND sends a request against a real server, or say that there is none.

## Report

One standalone message in English: a table of all items with their state; new findings with severity, file and line, concrete steps, why existing checks do not stop it, smallest fix, how sure you are; the answers to 3, 4 and 5; what you did not read; the verdict: may this land, and after which fixes?
