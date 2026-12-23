# 416 - RESEARCH wire dictionary program after the integration landed (tasks #2028, #2029, #2030, #2031, #2062, #2072, #2073, #2104)

Strategy: one research run, own worktree and branch `rs-wire-next-2210`, based on `origin/master` (master `1172d8c8f` or newer). READ-ONLY except the report `docs/dev-artifacts/reports/2026-12-10-wire-next.md`.

## Situation

The numeric wire dictionary integration landed on master as one squashed pull request (`88e993b9d`, "wire dictionary integration"), and two more batches landed after it. The task texts in the tracker are older than that landing and still say things like "C4k round 2 in lane wire-c4k-2209, third run", "strictness last step", "typed reply carrier landed with 3 export receipts", "slot registry, O8, records_idmsgpack literals remain". Nobody has re-measured what is really left on master. Roughly 45 local branches and worktrees named `wire-dict-*` / `wire-*` exist under `worktrees/`; most are leftovers of the program, some may carry unlanded work. Because the integration landed as a squash, `git cherry` and ancestry are useless for deciding "landed": compare file contents against `origin/master` instead.

## Read first

- The latest files of `docs/checkpoints/` (grep for `wire-dict`, `C4`, `O1`, `O6`, `O8`, `TypedReply`), the design documents under `docs/dev-artifacts/design/` that mention the wire dictionary, `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, the Rust wire code under `crates/query/shamir-query-types/src/wire/`, the TypeScript package `crates/client/shamir-client-ts/src/core/support/wire-dict/`.
- The earlier research answer for this program, if present in `docs/dev-artifacts/reports/` or the prompts folder (`research-wire-dict-next`).

## Questions

1. For EACH of the tasks #2028, #2029, #2030, #2031, #2062, #2072, #2073, #2104 (their scope sentences are above and in the checkpoints): on current master is it DONE (evidence: file:line and test names), PARTIAL (exactly what is missing), or NOT STARTED? Name the observable acceptance of each remainder.
2. For EVERY local branch/worktree whose name starts with `wire-` (get the list with `git worktree list`): classify it LANDED (its changes are in master: compare the blobs of the files it changed against `origin/master`), SUPERSEDED, or UNLANDED-VALUABLE (list the paths and commits that carry something master lacks). One table row per slug with a one-line evidence. Also say for each whether the worktree is dirty or has unpushed commits (`git -C worktrees/<slug> status --short`, `git rev-list --count <fork-ref>..<branch>` where a fork ref exists).
3. Propose at most 8 execution lanes that can start NOW from `origin/master` with pairwise disjoint file sets, in order of value: scope in paths, dependencies, test oracle observable in CI, whether it needs the server to keep accepting both the named and the numeric form.
4. What must NOT start before an owner decision, and why (only a dependency or version change needs the owner; every other open decision you settle yourself with one decision and a five-line reason).
5. The risks specific to a wire-format change (compatibility window, rollback) and the rule that keeps them safe.

## Answer

Verdict first (go / go with these lanes / hold), then sections 1 to 5 with file references; the report file holds the full tables.


## Rules (binding)

You are a READ-ONLY research lane. The only file you may create is the single report named in the brief, inside your own worktree; do not edit, move or delete any other file, here or anywhere else.

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo` of any kind, `npm`, `tsc`, `vitest`, test binaries, benches, WASM builds, e2e harnesses, or python unit tests of the CI helpers. Reading source, `git` read commands (`status`, `log`, `diff`, `show`, `cherry`, `rev-parse`, `cat-file`, `worktree list`, `branch`), `grep`/`ripgrep`, `gh` read commands (at most 40 calls in total, never a `--watch` or a loop; the API budget is limited) and `python -I` scripts that only read files are fine.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `commit` / `add` / `push`, or any git command that mutates the working tree, the index or a ref. NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files. Never write anything outside your worktree.

No dependency or version recommendation: a change of a dependency or a version is the owner's alone; where an answer would need one, say "OWNER (dependency/version)" and stop there. Every other open question is settled by you with ONE decision, the reason in at most five lines, and file:line evidence; do not hand questions back to the owner.

No machine path, drive letter, user name or temp folder in the report: paths relative to the repository root only.

## Answer

Write the full report to the file named in the brief (relative path, new file). Your final message is the answer in at most 40 lines: verdict first, then the numbered findings with file references, then the exact report path.
