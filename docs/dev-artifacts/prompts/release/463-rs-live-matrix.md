# 463 - RESEARCH: the live compatibility matrix of the numeric subscription path, and how a live test turns the opted-in cohort on without a production config key (tasks #2028 #2029 #2030, #2261)

Strategy: one research run, own worktree and branch `rs-live-matrix-2210`, based on `batch-n-2210` (the third wire batch, not yet landed: it holds the shared Rust wire contract of subscriptions, the Rust client reader and mux, both TypeScript demuxes, the server emission behind the immutable `BridgeProfile` and the lane-4 grant producer behind the default-off cohort selector). READ-ONLY except ONE report `docs/dev-artifacts/reports/2026-12-13-live-matrix.md`. You change nothing else: the orchestrator reads the report and launches the implementation lanes. No build, no test, no cargo, no npm.

## Situation

The program's section "lane 6" (report `docs/dev-artifacts/reports/2026-12-13-sub-push.md`, section 5, row 6, second half: live probes `M/numeric/{mod.rs,subscription.rs}`, `M/token/{ws.rs,ws/subscription.rs}`, the TypeScript live tests `e2e-subscriptions.test.ts` and `token/e2e-login.test.ts`, the grant-only local FFI fixture and the actual addon batch leg `tests/e2e/tests/03-batch-multi.test.js`; the path keys are defined at the top of that report) is the last piece before the numeric subscription path can be switched on for a proven cohort. The registry half of lane 6 is already in `batch-n-2210`.

The blocker: the cohort selector of lane 4 (`CohortSelector` in `crates/server/shamir-server/src/engine/db_handler/handlers/subscribe_handler.rs`, its default value `CohortSelector::DEFAULT`, the constructor `opted_in()`, and `ExecuteCtx::with_cohort` in `.../repo_admin/execute.rs`, which is `#[cfg(test)]`) can be set only inside the `shamir-server` crate's own unit tests. Live probes live in OTHER crates (`shamir-e2e`, `shamir-client` tests) and in TypeScript/Node harnesses that boot a real server, so they cannot reach it. A production configuration key for the cohort allowlist is an OWNER-visible surface (report 451 section 3.4: an explicitly opted-in dual-server cohort with a deployment allowlist, default off, no header, no handshake or `query_version` probe, no global last-codec flag). Lane 4 stopped at exactly that point.

## Questions (answer each with observed evidence, exact files and lines; mark observed vs inferred)

1. **Injection without a production key.** List every way a live test in another crate or in a Node/TypeScript harness could turn the opted-in cohort on: existing patterns in this repository for test-only seams reachable across crates (cargo features such as `test-util` or `testsupport`, hidden modules, builder methods on the server boot/config types used by `shamir-e2e`, environment variables, configuration files). For each: file and line of the pattern, what exactly would be added, and its visibility class: (a) no new surface (test-only, behind an existing feature or a `cfg(test)`-style gate that the e2e crate already enables), (b) a Cargo feature or manifest edit (owner-visible: say why), (c) a production configuration key (owner decision). State which way you recommend and why, including the failure mode "the seam ships enabled by accident in the production binary" and how each way proves it cannot.
2. **What the matrix proves with the cohort OFF.** The default-off behavior is itself a release claim. List the live legs that are meaningful with no injection at all and what each proves: named requests byte-identical, a numeric-request client against the default server keeps the legacy grant bytes, REST refusal control (REST has no stream), old numeric-unaware peers, shell existing goldens. Cite the existing tests that already cover part of it (`M/numeric/**`, `M/token/ws/numeric.rs`, `T/__tests__/connection/e2e-subscriptions.test.ts`, `.github/workflows/ts-e2e-nightly.yml`) with file:line, and the gap.
3. **What needs the cohort ON.** The exact live legs that cannot exist without injection (typed grant at the alias slot, numeric inner data, numeric outer frames, the Rust client mux and both TypeScript demuxes against a real server), the raw captures each must take (DB ack, outer frame, inner bin), and the failure mode each oracle catches (ack or push to the wrong rid/sub, a cap that leaks a slot, an error that becomes an empty success, high ids that alias, named local bytes that change). The rollback drill (cohort off again, no residue) as a test.
4. **Rust and TypeScript client surface.** What each public client can already send and read in the numeric mode today (`shamir-client` request codec opt-in, the token WebSocket client, the TypeScript native client): which of them can open a subscription and decode a typed grant, and what is missing to run the live legs from a TypeScript test. Facts from the code, not from the briefs.
5. **The napi addon and the shell.** Status of the numeric dial in `shamir-client-node` (a `test.skip` placeholder in `tests/e2e/tests/16-replication.test.js` is known), what the grant-only local FFI fixture and the batch leg need, and what is an OWNER decision about the addon surface. The shell stays named by decision: confirm from the code and the existing goldens.
6. **Split.** At most four implementation lanes with exclusive write sets (no overlap with files already owned by the merged lanes, report overlaps honestly), each with a ready brief text of at most 40 lines in the style of `docs/dev-artifacts/prompts/release/460-*.md`, its blockers, its CI targets (which `ci.yml` and `ts-e2e` jobs run it) and the oracles that make it provable. Rank them. Say which lane can start NOW with no owner decision (for example the cohort-off legs) and which must wait.

## Deliverable

One report, at most 300 lines, numbered sections matching the questions, observed evidence separated from inference, every claim with `file:line`. End with a short list of the OWNER decisions (plain words, one numbered item each: context, options, your recommendation).


## Rules (binding)

You are a READ-ONLY research lane. The only file you may create is the single report named in the brief, inside your own worktree; do not edit, move or delete any other file, here or anywhere else.

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo` of any kind, `npm`, `tsc`, `vitest`, test binaries, benches, WASM builds, e2e harnesses, or python unit tests of the CI helpers. Reading source, `git` read commands (`status`, `log`, `diff`, `show`, `cherry`, `rev-parse`, `cat-file`, `worktree list`, `branch`), `grep`/`ripgrep`, `gh` read commands (at most 40 calls in total, never a `--watch` or a loop; the API budget is limited) and `python -I` scripts that only read files are fine.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `commit` / `add` / `push`, or any git command that mutates the working tree, the index or a ref. NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files. Never write anything outside your worktree.

No dependency or version recommendation: a change of a dependency or a version is the owner's alone; where an answer would need one, say "OWNER (dependency/version)" and stop there. Every other open question is settled by you with ONE decision, the reason in at most five lines, and file:line evidence; do not hand questions back to the owner.

No machine path, drive letter, user name or temp folder in the report: paths relative to the repository root only.

## Answer

Write the full report to the file named in the brief (relative path, new file). Your final message is the answer in at most 40 lines: verdict first, then the numbered findings with file references, then the exact report path.
