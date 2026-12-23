# 441 - RESEARCH: close of the numeric wire dictionary program, the real replication-status envelope and step 8 (tasks #2072 #2073)

Strategy: one research run, own worktree and branch `rs-wire-close-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch). READ-ONLY except the report `docs/dev-artifacts/reports/2026-12-13-wire-close.md`. You change nothing else: the orchestrator reads your report and launches the implementation lanes from it. No build, no test, no cargo.

## Situation

After the wire batch (reply ID 4 typed, O8 operand codec, subscription codec provenance, Section-A named compatibility matrix, TypeScript C4l) the ledger shard `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_7.txt` still lists nine pending names: `SeedRepositoryStatus`, `ChangesSinceEvent`, `ChangesSinceRecordChange` and six `SchemaMigration*` types. Two implementation lanes already run in parallel on branches you can read: `wn8-migration-2210` (migration family, reply IDs 5-7, the two nested changes-since rows; the brief is `docs/dev-artifacts/prompts/release/439-wn8-migration-family.md` on that branch, in the main repository checkout under `worktrees/`) and `wn7-ts-c4m-2210` (TypeScript C4m). Do NOT duplicate them. Read the previous plan `docs/dev-artifacts/reports/2026-12-10-wire-next.md` and the decisions of `docs/dev-artifacts/reports/2026-12-10-open-questions.md` section 7 (wire-dictionary row): they bind you, do not reopen them.

## Questions (answer each with observed evidence, exact files and lines; mark observed vs inferred)

1. `SeedRepositoryStatus` and the REAL replication status. Decision O3 reserves reply ID 3: neither emit nor accept `SeedRepositoryStatus` until the real live status envelope and row shape have an agreed typed contract; a dead DTO must not be impersonated to empty the shard. Find the real producers (the `replication_status` subscription/admin envelope and its row variants: server side), every reader (Rust client, shell output, TypeScript client, napi), the exact bytes both forms emit today (named), and what the old `SeedRepositoryStatus` struct actually is (who constructs it, who reads it, is it dead). Propose the minimal correct disposition: retire the dead type, or type the real envelope (then: the DTO shape, the reply ID or slot, the reader-first order, the oracles, the shell parity), with the exact write set of an implementation lane and a ready brief text (same style as the briefs in `docs/dev-artifacts/prompts/release/421-*.md`..`426-*.md`, no more than 40 lines).
2. Step 8 (#2073): what exactly must be true for the ratchet to reach zero. Inventory (observed) the ledger code (`ledger/status.rs`, the hook inventory `ledger/hooks.txt` with its owner and hook columns, the ledger tests), what each retained hook and terminal needs as a PROOF (never zero by deleting an inventory), which Section-A consumers (`docs/dev-artifacts/design/wire-keyword-dictionary.md` lines 216-233 and 344) already have named-compatibility fixtures after the Section-A matrix lane (`f5dc71ad1` and its tests on your branch) and which still have none (REST, local SDK/napi, shell output, WASM, persistence/journal/catalogue, signing). Say which of the missing fixtures can be authored NOW in parallel with the migration lane and which wait for it; give each a write set and a ready brief text (at most 30 lines each).
3. What else blocks the program from a green end-to-end of #2028/#2029/#2030/#2031 that no current lane covers: list the gaps (live Rust client legs, follower factory, the HTTP bodyless selector wiring, numeric outer push envelopes, napi and shell network legs), each with observed evidence, a verdict (needed before 0.1.0 or not, per the decisions already recorded) and the order. Do not propose anything that needs a dependency or version change; mark such items as owner decisions.
4. A ranked list of at most six lanes that can run in PARALLEL right now with pairwise disjoint write sets (say which files each owns), each with its blockers.

## Deliverable

`docs/dev-artifacts/reports/2026-12-13-wire-close.md`, at most 250 lines, English, tables allowed. The first line is the verdict in one sentence. Then: answers 1-4. Mark every claim observed or inferred. Cite repository-relative paths and lines only (no machine paths).


## Rules (binding)

You are a READ-ONLY research lane. The only file you may create is the single report named in the brief, inside your own worktree; do not edit, move or delete any other file, here or anywhere else.

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo` of any kind, `npm`, `tsc`, `vitest`, test binaries, benches, WASM builds, e2e harnesses, or python unit tests of the CI helpers. Reading source, `git` read commands (`status`, `log`, `diff`, `show`, `cherry`, `rev-parse`, `cat-file`, `worktree list`, `branch`), `grep`/`ripgrep`, `gh` read commands (at most 40 calls in total, never a `--watch` or a loop; the API budget is limited) and `python -I` scripts that only read files are fine.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `commit` / `add` / `push`, or any git command that mutates the working tree, the index or a ref. NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files. Never write anything outside your worktree.

No dependency or version recommendation: a change of a dependency or a version is the owner's alone; where an answer would need one, say "OWNER (dependency/version)" and stop there. Every other open question is settled by you with ONE decision, the reason in at most five lines, and file:line evidence; do not hand questions back to the owner.

No machine path, drive letter, user name or temp folder in the report: paths relative to the repository root only.

## Answer

Write the full report to the file named in the brief (relative path, new file). Your final message is the answer in at most 40 lines: verdict first, then the numbered findings with file references, then the exact report path.
