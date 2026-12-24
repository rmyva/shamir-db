# #2540 The code in the client guides is checked by type in CI

Read `00-common.md` first.

`docs/guide-docs/guide/node-client.md` and `docs/guide-docs/guide/rust-client.md` hold many code blocks that nothing checks. The TypeScript blocks of the other guide pages are already checked by `.github/actions/docs/examples`: read it first, together with the edges for guide pages in `scripts/ci/matrix/edges.toml`.

1. Node: check the JavaScript blocks against the published types of the Node binding (`index.d.ts`, `errors.js` and its types), in a job that already has them. Extend the present extractor, do not write a second one.
2. Rust: check the Rust blocks against `shamir-client` and `shamir-query-builder` by compiling them, without running them and without a new dependency or a new crate. Prefer what cargo offers already for documents; the project does not run doc tests in the ordinary lane, so say which job compiles them and prove by reading that it does.
3. A block that is only a fragment is marked in the page the way the present action marks one. A checked page with no block found fails the check.
4. Repair every block that is wrong. Where the page and the code disagree, the code decides; report it if the code looks wrong.
5. A change of either page must select the job: add the edges and tests of the selector. A job nobody requires is not a check: see that the merge gate needs it.
6. Python tests for what you change in the extractor. You may run those Python tests locally (`python -I -m unittest`), nothing else.

Your files: the two pages, `.github/actions/docs`, the job steps in `.github/workflows/ci.yml` that call it, `scripts/ci/matrix`, their tests. Rust source only when an example shows a real defect; report it first. Not yours: the engine and the server.
