# #2554 A refused `Execute` that was slow appears in the slow-query log

Read `00-common.md` first.

**Problem.** `crates/server/shamir-server/src/engine/db_handler/repo_admin/execute.rs`: the slow-query line is written only after the batch ran. A request that waited for the response budget (`RESPONSE_BUDGET_WAIT`) and was then answered `server_busy`, or was cancelled while waiting, leaves no line, though it was slow for the user. `TxExecute` and cursors are already covered through `warn_slow_request` (`db_handler/handler/attach.rs`).

1. List every way out of the function and say for each whether it writes a line today: refused admission, budget wait, cancellation, a reply too large, an encoding failure, a refused subscription activation.
2. Every `Execute` over the threshold writes exactly one line, whatever its outcome, with the same fields and an `outcome` that names the refusal. Measure from the arrival, so that the wait counts. Prefer one place around the function to one call per exit.
3. No new content: no query text, no values, no secrets. A refusal below the threshold writes nothing, so a flood of quick refusals does not flood the log.
4. Tests with the existing seam `with_slow_query_elapsed`: refused by budget, cancelled while waiting, success still gives exactly one line, threshold 0 gives none. No sleeps.

**Documents.** The slow-query section of `guide/07-operations.md`, `KNOWN_LIMITATIONS.md` if it names the gap, `CHANGELOG.md`.

Your files: `crates/server/shamir-server/src/engine/db_handler`, the documents above. Not yours: `boot/`, `server_meta.rs`, `.github`.
