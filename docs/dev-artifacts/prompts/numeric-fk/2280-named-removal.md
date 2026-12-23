# Brief 2280: the last of the name-keyed wire form goes

Task #2280: L2-G, then L3-H, then L4-I. Agent type: `sh`. Worktree: `named-removal`, at the head of `next-landing`.

Read `docs/dev-artifacts/reports/2026-12-21-plan-named-removal.md` (lanes L2-G, L3-H, L4-I and their acceptance) and `docs/dev-artifacts/reports/2026-12-21-decisions-named-removal.md` (binding). Their file lists are older than the merges since; search the tree.

1. **L2-G.** Delete `BodyCodec`, `sniff_root`, `reply_codec`, the `AdminReplyCodec` mapping, `StashedProjectedReply.codec`, the codec header and its errors, the named variants of the decode errors and the test shim. One numeric entry for a request and one for a reply. A named or mixed body is still refused with the same typed error and the same bytes on the wire as today: keep a test that sends one.
2. **L3-H.** Current protocol pages, guides and client documents describe no dual form, sniffing, header or rollout. `docs/dev-artifacts` stays as history. The skipped numeric `replication_status` test in `tests/e2e/tests/16-replication.test.js` runs or is replaced by live evidence; then remove its allowance in `.github/actions/live-node/action.yml`.
3. **L4-I.** The removal register goes to zero with evidence per row, rows for files that no longer exist included; the zero check is strict, and its mutation tests still fail on a resurrected token.

No change of the wire form itself, of a registered number or of a vector. Stored data written before field ids is another matter: its readers (`system_store/catalogue/schema_migrations`, storage) stay.

Sibling lanes: `client-parity` (clients, `client-matrix.md`, guides about clients), `migration-history`, `drop-removes-data`, `shlang-strings`. In shared guide pages change only what belongs to this subject.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

