# 451 - RESEARCH: numeric subscription grants, inner data and the outer push envelope, reader-first plan (tasks #2028 #2029 #2030)

Strategy: one research run, own worktree and branch `rs-sub-push-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch). READ-ONLY except ONE report `docs/dev-artifacts/reports/2026-12-13-sub-push.md`. You change nothing else: the orchestrator reads your report and launches the implementation lanes from it. No build, no test, no cargo, no npm.

## Situation

The numeric wire dictionary program needs, before the final strict step (#2031), the subscription path to speak numeric end to end. The previous research report on branch `rs-wire-close-2210` (file `docs/dev-artifacts/reports/2026-12-13-wire-close.md`, section 3 row "3. Subscription grants/inner data, then outer push") lists the evidence and the acceptance in one paragraph; read it and the previous plan `docs/dev-artifacts/reports/2026-12-10-wire-next.md`, plus decisions of `docs/dev-artifacts/reports/2026-12-10-open-questions.md` section 7 (wire-dictionary row): they bind you, do not reopen them. Lines already running or finished that you must NOT duplicate: wn4 (subscription codec provenance, landed in the first wire batch), wn7 (TypeScript C4m: `BatchOp`/`SubscribeOp`/`DeliverMode` and the Execute roots), wn8 (migration reply family), S8a/S8b (the real `replication_status` typed reply, ID 8), fx-m (production follower factory codec). Their briefs are in `docs/dev-artifacts/prompts/release/` on this branch or in the worktrees of the same name under `worktrees/`.

## Questions (answer each with observed evidence, exact files and lines; mark observed vs inferred)

1. Inventory every producer and every consumer of subscription traffic, by kind: the grant/ack reply of `subscribe` (including `sources_count`, `unsubscribe`, `sub_id`), the push kinds Event, Records, Keys, snapshot, reactive batch results, SlowConsumer, Gap, Ready, Closed, and the inner payloads (cache/bridge/reactive paths). For each: the writer (file, function), the codec it uses today (named / numeric / chosen by the request codec), the `rollout hold` that maps Numeric to Named before the spawn (`subscribe_handler.rs`), the Rust client reader (mux reader), the TypeScript readers (native client, token WS), shell, napi, and the exact current bytes where reproducible.
2. What is the minimal correct typed contract: which of these are new typed DTOs or reply IDs, which are existing roots, which stay named by decision (auth/close, local buffers, catalogue, WASM, signed bytes stay out). Give the DTO shapes, the ID allocation (the typed reply carrier is `TypedReply` with IDs 0-2 export, 3 forbidden/reserved, 4 changes-since, 5-7 migration, 8 reserved for the real replication status; do not collide), the scanner/ledger/snapshot consequences (`wire-dictionary.json`, the ledger shards, the hook inventory) and the exact oracle vectors the reader lane must pin.
3. The deployment order and the compatibility story: readers first in Rust client, TypeScript native and token WS demux (route all push kinds by sub id and sequence, preserve bin data and gaps, early pushes before the ack, limits, cleanup), THEN writers per kind for proven peers; what an old client sees against a new server, what a new client sees against an old server, what happens on a numeric request against a peer that does not speak it, and the rollout hold's removal condition.
4. Dependency and edge questions: any plan that needs a new crate edge, dependency or version change is an OWNER decision; list those separately and propose a variant that needs none (existing server/client access to both crates: `shamir-server/Cargo.toml` lines near 38 and 46, `shamir-client/Cargo.toml` lines near 10-14) without changing the dependency graph of `shamir-connect`.
5. Split into at most six independent implementation lanes with exclusive write sets (no overlap with the lines listed above; report overlaps honestly), each with a ready brief text of at most 40 lines in the style of `docs/dev-artifacts/prompts/release/444-*.md`..`447-*.md`, its blockers, its CI targets and the oracles that make it provable. Rank them.

## Deliverable

One report, at most 400 lines, numbered sections matching the questions, observed evidence separated from inference, every claim with `file:line`. End with a short list of the OWNER decisions (plain words, one numbered item each: context, options, your recommendation).


## Rules (binding)

You are a READ-ONLY research lane. The only file you may create is the single report named in the brief, inside your own worktree; do not edit, move or delete any other file, here or anywhere else.

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo` of any kind, `npm`, `tsc`, `vitest`, test binaries, benches, WASM builds, e2e harnesses, or python unit tests of the CI helpers. Reading source, `git` read commands (`status`, `log`, `diff`, `show`, `cherry`, `rev-parse`, `cat-file`, `worktree list`, `branch`), `grep`/`ripgrep`, `gh` read commands (at most 40 calls in total, never a `--watch` or a loop; the API budget is limited) and `python -I` scripts that only read files are fine.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `commit` / `add` / `push`, or any git command that mutates the working tree, the index or a ref. NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files. Never write anything outside your worktree.

No dependency or version recommendation: a change of a dependency or a version is the owner's alone; where an answer would need one, say "OWNER (dependency/version)" and stop there. Every other open question is settled by you with ONE decision, the reason in at most five lines, and file:line evidence; do not hand questions back to the owner.

No machine path, drive letter, user name or temp folder in the report: paths relative to the repository root only.

## Answer

Write the full report to the file named in the brief (relative path, new file). Your final message is the answer in at most 40 lines: verdict first, then the numbered findings with file references, then the exact report path.
