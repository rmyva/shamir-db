# #2553 The same form of `tx_id` and `abort_code` in both JavaScript clients

Read `00-common.md` first.

**Problem.** For the same reply the TypeScript client gives `tx_id: 7n` and `abort_code: 6n`; the Node client gives `7` for a small value (`src/tests/execute.test.js` near line 461) and a `bigint` for a large one. Both declare `U64 = number | bigint`, so the caller must handle two forms, and `===` fails without a word.

**Decision (binding).** In every reply, in both clients:
- `tx_id` is always a `bigint`, also when small: it is an identifier over the whole u64 range, and receipts and `changesSince` already give a `bigint`.
- `abort_code` is always a `number`: it is a small code to compare with a constant. A value above `Number.MAX_SAFE_INTEGER` is a malformed reply and refused as such.

1. Find every path that yields a transaction: batch reply, interactive transaction, `db.tx`, the transaction on an error object, single call, receipts, replayed outcome, browser and Node builds. All give the same form.
2. The types say exactly this: `tx_id: bigint`, `abort_code?: number`, in both packages. The encoders accept what the decoders give (round trip).
3. `snapshot_version` and `commit_version` are out of scope; report if the two clients differ there.
4. Look for users of the old form: guides, examples, the shell, `tests/e2e`, live tests of both clients.
5. Tests: the same table of replies (small, above 2^53, no code) for both clients, type-level tests in both, one check for the pair in `tests/e2e/packaging/consumer.ts`.

**Documents.** `guide/node-client.md`, the TypeScript client docs, `TRANSACTION_OUTCOMES.md` where it shows the client form, `CHANGELOG.md` ("Breaking:").

Your files: `crates/client/shamir-client-ts`, `crates/client/shamir-client-node`, `tests/e2e`, the documents above. Not yours: the Rust client, the server, `.github`.
