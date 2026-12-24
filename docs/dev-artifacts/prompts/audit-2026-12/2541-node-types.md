# #2541 The published types of the Node client say what it returns

Read `00-common.md` first. Found while type-checking the guide (#2540): `execute` is declared as `Promise<object>`, `commit_version` after `txCommit` and `kid` after `addAuthKey` come out as `unknown`, so a TypeScript user must cast.

1. Go through every public declaration of the Node client (`js/wrapper.d.ts`, `js/facade/*.d.ts`, `errors` types) and compare it with what the JavaScript and the native binding really return. Repair the ones that are looser than the truth. Read the value in the code before you type it: a field that is absent in some replies is optional, a number that may be a `bigint` is typed so.
2. Reuse the types of `@shamir/client` only if the package can do so while that peer dependency stays optional: `consumer.ts` must type-check without it. Otherwise declare the shape here.
3. No change of behaviour at run time. Hand-written declarations only; `native/index.d.ts` is generated and stays.
4. Extend `tests/e2e/packaging/consumer.ts` so that it uses each repaired result without a cast; it fails on the old declarations.
5. Remove the casts #2540 had to put into `docs/guide-docs/guide/node-client.md` (three places with `@type`), and `any` declarations that became unnecessary.

Your files: the Node client package except native code, that guide page, `CHANGELOG.md`. Not yours: Rust source, the TypeScript client, `.github`, `scripts`.
