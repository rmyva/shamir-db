# Brief 2079b: the parts the program review did not read

Task #2079. Agent type: `sm`. Read only, in worktree `macos-2478` (branch `landing-6`). Three readers, one part each; your launch message names yours. Range `git diff e3a3b17a5..HEAD`; read the files of your part whole, not only the diff. Trust the code, not comments, briefs or the CHANGELOG.

- **Part A, clients in TypeScript and JavaScript:** `crates/client/shamir-client-ts/src/core/{builders,receipts,visibility,protocol}/**`, `core/support/wire-dict/adapters/**`, `core/support/dictionary/**`, `core/client/**`; `crates/client/shamir-client-node/{js,src}/**`. Generated tables and tests are not to be read, except where you need them.
- **Part B, migration and replication:** `crates/engine/shamir-db/src/shamir_db/execute/admin_db/schema_migration/**`; `crates/server/shamir-sync/src/sync/replication/**` and `replication_seed/**` without tests.
- **Part C, language and WASM:** `crates/wasm/shamir-lang/src/**`, `crates/wasm/shamir-wasm-host/src/**`, `crates/wasm/shamir-wasm-admission/src/**`, `crates/wasm/shamir-sdk/src/**` without tests.

Questions: a wrong answer or value; a lost or doubled write; a state after a crash that no start repairs; a caller who gets more than his rights, also through error text or timing; something accepted and ignored in silence (a value that resolves to nothing, `_ =>` over a wire or operator type, an unused parameter, a default that hides an error); a wait without an end; two sides that disagree about a request, a reply or an error. Part C also: a program that compiles and computes something else than its source says, a guest that leaves its limits.

Known, do not report: unregistered field names in subscription filters, unnamed admin replies in the Rust client, the reply of `create_index` with `if_not_exists`, rights to the dictionary, `$query` paths in `bind`.

Report in English, one message: findings by severity with file and line, the concrete request, program or sequence, expected and actual result, how sure you are, and whether it came with the range or is older. No wishes and no style. End with an exact list of what you did not read.

Change no file. No compilation, build or test run. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
