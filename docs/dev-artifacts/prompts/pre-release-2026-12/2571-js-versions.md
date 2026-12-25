# #2571 The same form of `snapshot_version` and `commit_version` in both JavaScript clients

Read `00-common.md` first, then `2553-js-txid.md`: this is the same work for two more fields, and that change (commit `f4cfbba75`) shows the places.

**Problem.** The TypeScript client declares `snapshot_version: number | bigint` and `commit_version?: number | bigint` (`core/client/api/internals.ts`, `core/support/wire-dict/adapters/impl/c4c2/transaction-info.ts`, `core/support/dictionary/numeric/executor.ts`), while receipts and `changesSince` already give a `bigint`. The Node client gives a `number` for a small value (`src/tests/execute.test.js`, `snapshot_version: 9`). A caller must handle two forms, and `===` fails without a word.

**Decision (binding).** In every reply, in both clients, `snapshot_version` and `commit_version` are always a `bigint`, also when small: they are positions over the whole u64 range. Absent stays absent (`undefined` or `null`, as that reply has it today).

1. Confirm the statements above in the code first. Then find every path that yields either field: opening a transaction (`tx_opened`), the transaction of a batch reply, `db.tx`, the transaction on an error object, a single call, receipts, a replayed outcome, `changesSince`, subscription events, browser and Node builds. All give the same form.
2. The types say exactly this in both packages. Inputs that take a version (a read as of a version, `changesSince` from a position, a visibility wait) accept `number | bigint` as today; what a decoder gives, the encoders accept (round trip).
3. `tx_handle` and other small counters are out of scope; report if the two clients differ there.
4. Look for users of the old form: guides, examples, the shell, `tests/e2e`, live tests of both clients. A comparison with a number literal there is a silent failure after this change: correct each one.
5. Tests: extend the shared table of replies of #2553 (`transaction-integers`: small, above 2^53, absent) to these fields for both clients, type-level tests in both, one check in `tests/e2e/packaging/consumer.ts`. State for each test why it fails on the old code.

**Documents.** `guide/node-client.md`, the TypeScript client docs, `TRANSACTION_OUTCOMES.md` where it shows the client form, `CHANGELOG.md` ("Breaking:", next to the entry of #2553).

Your files: `crates/client/shamir-client-ts`, `crates/client/shamir-client-node`, `tests/e2e`, the documents above. Not yours: the Rust client, the server, `.github`. If `native/index.d.ts` or `native/index.js` of the Node binding would change, say so and do not edit them by hand: CI regenerates and compares them.
