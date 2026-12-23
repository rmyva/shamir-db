# Brief: TS-LIVE-FIX (task #2434, part 1) - the TypeScript client works against a real server again

`master` switched to the numeric wire (PR 714). The unit tests of `crates/client/shamir-client-ts` are green, but the live suites (`src/__tests__/**/e2e-*.test.ts`), which need a real server and are skipped in the pull request gate, fail: 272 tests in 35 files. First errors, grouped (count, message):

- 158: `db error [invalid_request]: Invalid request` - the server refuses what the client encoded (schema validators, DDL, vector, transactions, permissions, data, subscriptions, cursors ...)
- 113: `named-form value is missing struct field "db"` from `encodeDbRequest` (`core/support/wire-dict/root/payload.ts`)
- 4: `$query path needs a field-id resolver` (`bridge/lower-filter.ts`)
- 3: `string-array member requires an array of strings` (`bridge/lower-schema.ts`, permissions)
- 2: `CreateIndexOp requires a dictionary scope`
- the rest look like consequences (a login or a setup step failed before)

This is what an application would see: treat it as product defects first and as outdated tests second.

## Goal

Every live suite passes against the real server, because the client is right. For each group find the root cause, name whether the client, the server or the test is wrong, and fix it there. The numeric wire itself (`numeric_vectors.json`, `wire-dictionary.json`, the Rust types) is the contract and does not change; if you find that the Rust side is wrong, stop that item and report it with evidence. A test is changed only when it uses an API that was removed on purpose; its assertion keeps its meaning. No test is skipped or deleted.

Work out why the unit tests stayed green: for each root cause add a unit test that fails without the fix and needs no server, preferably one that encodes the operation the live test sends and compares it with the bytes the Rust types accept (vectors, or a decode through the shared fixtures). Look for the whole class of each error, not only for the failing instance: every builder and every admin operation of the client goes through the same lowering.

The server hides the reason of `invalid_request` from the client. Do not weaken that. Compare the encoded bytes with the Rust `Deserialize` of the operation instead.

## Not yours

Session, login and reconnect code (`core/protocol`, `session-wire`, `platform`) and the auth-key builders: the authorization branch replaces them. `.github/**` and `scripts/ci/**`: the gate lane changes them. `crates/**/*.rs`, except test-only additions you can justify.

## What may run here

Allowed: `npm ci` once, `npm run typecheck` and single vitest files or folders in the package of this worktree, always under the CPU cap given in the launch message, one at a time, output to a log file outside the repository. NOT allowed: cargo in any form, building the server, the live suites, a full vitest run more than once at the end. The live run happens in CI; the orchestrator starts it and sends you the result, so finish with "ready for the live run" and expect a second round.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. No push, no sub-agents. At most 7 entries per folder and 1000 lines per source file, one primary export per file, terse comments, no private machine path in any file.

## Report

One standalone message in English: per root cause the evidence, the fix (file and line), the new unit test, how many live failures it explains; tests changed and why; what stays unexplained; public API changes; the results of typecheck and vitest.
