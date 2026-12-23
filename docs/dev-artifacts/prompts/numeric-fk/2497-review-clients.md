# Brief 2497: independent review of the client defects of landing 6

Task #2487. Agent type: `sm`. Read only, in worktree `macos-2478`, branch `landing-6`.

Subject: commits `54f94d28d` and `40783cc70` (`git show`). Briefs of the author: `2490-client-defects.md`. You did not write it; assume nothing in it is right. Nothing of it has run in CI yet: Rust code was never compiled by the author, so read for compile errors too.

Decisions that are not findings: `NaN` and the infinities are refused in writes and in filters built by the Rust builder; alpha versions of client and server need not work together; a repeated alias is refused.

Questions:

1. Non-finite floats. Is there a write path of the server that still stores one: insert (encoded records, computed values, `on_conflict` update), `set`, `update` (whole set and per-row computed values), a loop body, a transaction, a reactive delivery, a function's own insert? Which paths copy stored bytes and must not refuse (replication, restore, import, migration, TTL and foreign-key maintenance)? Can an old row holding `NaN` still be updated in another field, deleted and moved?
2. The cost on the write path: is a record walked more often than needed?
3. Node `runLive` and TypeScript subscriptions: every way an iteration ends (lost connection, `close`, `disconnect`, `logout`, unsubscribe, slow consumer, dropped source, abort, a client closed before the first push). Each either ends quietly or rejects as `client-matrix.md` says; no iteration waits forever, no unhandled rejection, no leak of the router entry.
4. Shell `data watch`: when does the Rust stream end by itself although the connection lives (unsubscribe, slow consumer, dropped source)? Would `connection_lost` then be a lie?
5. The integer scan of the shell (`data/document/source.rs`): strings with escapes, exponents, `-0`, keys, numbers at the end of the input, invalid UTF-8, large documents.
6. Builder refusals: is one valid request now refused, or one invalid form still let through? Does every member a builder can set pass every lowering?
7. Exact integers from 2^53 to `u64::MAX` and down to `i64::MIN` on every write and filter path of TypeScript and Node.
8. Tests: does each fail without its change? Do the documents and `CHANGELOG.md` say what the code does?

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: every `cargo` command, `./scripts/test.sh`, `npm`, `tsc`, `vitest`, WASM builds, e2e and integration harnesses. If you believe a run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Read-only git is allowed. Edit no file. Do not start sub-agents. Never kill a process you did not start.

Report: one standalone message in English. Verdict first. Then findings by severity, each with file and line, the sequence that shows it, expected and actual, and how sure you are. Then what you checked without a finding, and what you did not read.
