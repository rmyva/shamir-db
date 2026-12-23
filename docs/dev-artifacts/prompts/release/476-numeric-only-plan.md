# 476 - RESEARCH: the plan to make the compact (numeric) wire the ONLY wire and delete the named one everywhere (owner decision 2026-12-14)

Role: research lane (read-only, no code changes). Worktree `worktrees/numeric-only-plan-2210` (branch from `master`); the only file you create is the report `docs/dev-artifacts/reports/2026-12-14-numeric-only-plan.md`.

## The owner's decision (intent, verbatim in meaning)

"Only the compact exchange with the server must exist, always. The old one is simply deleted, ratcheted to ZERO everywhere." So: no Named/Numeric choice, no default-OFF cohort, no `bodyCodec` / `with_body_codec` option left, no named-form codec, no string-key tolerance, in the server, the Rust client, the TypeScript client, the napi/Node binding and the shell. Everything the program previously kept "named by decision" (shell, napi, handshake / binding / transport envelopes, any REST or HTTP JSON endpoints, error replies, push frames, replication) is now IN QUESTION: your report must say, per surface, what exists today, whether it can be made numeric, and whether it MUST stay in another encoding for a reason the owner has to confirm (for example a plain HTTP/JSON health or REST surface, the SCRAM handshake envelopes, browser fetch). Do not decide those; list them as precise owner questions with your recommendation.

## Read first (the existing program)

Under `docs/dev-artifacts/`: the wire dictionary design documents, `reports/2026-12-10-wire-next.md`, `reports/2026-12-13-live-matrix.md`, `reports/2026-12-13-sub-push.md`; the protocol spec `docs/guide-docs/client-server-protocol-spec/`; code: `crates/query/shamir-query-types/src/wire/` (dictionary, ledger, `numeric_vectors.json`, the `WireCodec` derive and its `named_with` forms), `crates/query/shamir-query-types/src/ops/subscription_wire/`, the Rust client `crates/client/shamir-client` (`BodyCodec`, `with_body_codec`, the numeric request path, `Client::execute_with_grants`), the TypeScript client `crates/client/shamir-client-ts` (`bodyCodec`, `core/support/wire-dict/`, `grant-dial.ts`, the C4 adapters, the builders), the napi binding, the shell, the server dispatch (`crates/server/shamir-server`: `db_handler`, `subscribe_handler`, the cohort selector and `BridgeProfile`), transports (`crates/net`), and the ratchet that counts named forms (search `ratchet`, `named_form`, `named_with`, `COMPAT`, `fixtures` in the wire crates). Note: the TypeScript numeric dial (opt-in `bodyCodec`) just landed and refuses every request whose members are not in adapter form (filters, select items): that gap is the "bridge" below.

## Deliver (the report)

1. **Inventory by surface** with counts and file anchors: every place a named / string-key form is produced or accepted today (server decode and encode, Rust client, TS client builders and adapters, napi, shell, transports, docs and guides, tests and fixtures, the compatibility matrix), split into generated (WireCodec `named_with`) versus hand-written.
2. **The bridge**: the TypeScript builders emit serde-form values (bare table strings, `[repo, table]` tuples, filters like `{ eq: [...] }`) while the numeric adapters take `{ variant, ... }` / `{ repo, table }` forms. Describe exactly what a complete bridge (or a builder rewrite) must cover, which builder families are affected, and the cheapest correct design (typed builders emitting adapter forms directly versus a converter), and the Rust-client equivalent if any.
3. **Staged plan** in dependency order with PARALLEL lane groups of disjoint write sets (each lane: scope, write set, oracle and test strategy, blockers), covering: server-side removal of named decode and of the OFF cohort, client option removal (Rust, TypeScript, napi, shell), the TS bridge, live legs against a real server (always numeric), strict string-key removal, docs and spec, the compatibility-fixture ratchet to zero, the release-gate impact. Mark which lanes can start immediately and which need an owner answer first. No lane may require a local build (CI is the compiler).
4. **Risks and ordering traps** (what breaks if X is removed before Y; flag days; what the CI matrix and its self-check must learn), and an effort estimate per lane (small / medium / large).
5. **Owner questions**: numbered, plain language, each with options and your recommendation.


## Rules (binding)

You are a READ-ONLY research lane. The only file you may create is the single report named in the brief, inside your own worktree; do not edit, move or delete any other file, here or anywhere else.

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo` of any kind, `npm`, `tsc`, `vitest`, test binaries, benches, WASM builds, e2e harnesses, or python unit tests of the CI helpers. Reading source, `git` read commands (`status`, `log`, `diff`, `show`, `cherry`, `rev-parse`, `cat-file`, `worktree list`, `branch`), `grep`/`ripgrep`, `gh` read commands (at most 40 calls in total, never a `--watch` or a loop; the API budget is limited) and `python -I` scripts that only read files are fine.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `commit` / `add` / `push`, or any git command that mutates the working tree, the index or a ref. NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files. Never write anything outside your worktree.

No dependency or version recommendation: a change of a dependency or a version is the owner's alone; where an answer would need one, say "OWNER (dependency/version)" and stop there. Every other open question is settled by you with ONE decision, the reason in at most five lines, and file:line evidence; do not hand questions back to the owner.

No machine path, drive letter, user name or temp folder in the report: paths relative to the repository root only.

## Answer

Write the full report to the file named in the brief (relative path, new file). Your final message is the answer in at most 40 lines: verdict first, then the numbered findings with file references, then the exact report path.
