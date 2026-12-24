# #2542 The types of the TypeScript client say what it returns

Read `00-common.md` first. Found while typing the Node client (#2541); confirm both.

1. `DdlOpState` and `DdlOpKind` in `crates/client/shamir-client-ts/src/core/types/write/batch.ts` declare `{ kind: 'succeeded', completed_at }`. The decoder (`wire-dict/adapters/impl/c4d/bridge/project-result.ts`) seems to give `{ succeeded: { completed_at } }`, and a plain string for a state without fields. The behaviour of the decoder decides, unless the guide or an existing user promises the other shape: then report before you change anything. Look for code that reads the wrong shape (waiting for a DDL operation, the shell, examples) and repair it.
2. A builder call `.execute(client, db)` with a `ShamirClient` of the Node package does not type-check, because the TypeScript package declares integers of replies as `number` while the Node client returns `number | bigint`. Find what the TypeScript client itself returns for an integer above 2^53. If it can be a `bigint` there too, the declaration is wrong and is widened. If it never is, make only the parameter that takes a foreign client accept the wider reply. Choose the smallest change that is true; do not cast.
3. Tests: a type-level test for each (the package has a place for them, or `tests/e2e/packaging/consumer.ts` for the pair of both packages), and a run-time test that decodes a finished and a running DDL operation and compares with the declared shape. Say why each fails on the old code.
4. The shapes in `crates/client/shamir-client-node/js/facade/replies.d.ts` must stay equal in meaning.

Your files: `crates/client/shamir-client-ts`, `tests/e2e/packaging/consumer.ts`, the client guides, `CHANGELOG.md`. Not yours: Rust source, `.github`, `scripts`.
