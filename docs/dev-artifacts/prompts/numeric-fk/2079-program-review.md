# Brief 2079: one independent review of the whole program

Task #2079. Agent type: `sm`. Read only, in worktree `macos-2478` (branch of the same name: upstream master plus the two landings that are still in CI). You had no part in this work. Range of the program: `git diff e3a3b17a5..HEAD` (about 13 000 lines of briefs and reports in `docs/dev-artifacts` excluded); it is far too large to read whole, so spend your reading where the questions are. Trust the code, not briefs, reports, comments or the CHANGELOG.

**Never read by any reviewer, read these first**
1. The TypeScript client: `crates/client/shamir-client-ts/src/core/**` (dictionary, codecs, lowering of batches, sessions, errors) and `src/platform/**`.
2. The Node binding and its wrapper: `crates/client/shamir-client-node/**`.
3. The follower loop: `crates/server/shamir-sync/src/sync/replication/follower_loop/**` and what decides between retry, stop and terminal state.
4. Schema migration: `crates/engine/shamir-db/src/shamir_db/execute/admin_db/schema_migration/**`.
5. Recursion on by default in `crates/wasm/shamir-lang/**` and the stack budget that admits it; the bundled browser client.

**Questions for all of it**
a. A wrong answer, a lost or doubled row, a write that is acknowledged and lost, a state after a crash that no start repairs.
b. Rights: a caller who reads, writes, subscribes or learns (error text, count, timing of a refusal, event, dictionary name) more than he may; a token, key or session that outlives its end.
c. Something accepted and ignored in silence: a parameter with a leading underscore, a value that resolves to nothing, a default that hides an error, a match arm `_ =>` over a wire or operator type. The move to numeric field ids (`282c6e1d3`) lost one feature this way.
d. A wait without an end, a lock held across a wait on its own holder, work in proportion to all data on a path that runs per request.
e. The four clients (Rust, TypeScript, Node, shell) and the server disagree about a request, a reply or an error.
f. Tests whose name promises more than they check, for the most dangerous findings of the CHANGELOG section "Unreleased".

**Open lines, say "do" or "drop" with a reason**
1. `destroy()` of `ReconnectState` in Node: secrets are wiped only at garbage collection.
2. `replication_bookmark()` is readable while its commit is synced, before the rows are visible.
3. An interrupted sorted `RENAME INDEX` keeps both names unreadable by index until a restart; answers are right.
4. `bind` and the list of `for_each` resolve `$query` paths with an empty field dictionary: a loud error where a call parameter works.
5. The `initial` snapshot of a `batch` or `call` subscription sends plain records and does not run the delivery.

Report in English, one message: a verdict in one paragraph, then findings by severity with file and line, the concrete request or sequence, expected and actual result, how sure you are, and whether it is new in this program or older. Then the five open lines. No wishes and no style. End with an exact list of what you did not read.

Change no file. No compilation, build or test run. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
